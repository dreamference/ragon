"""Offline component totals from two small programs measured by coverage.py 7.17."""

import json
import runpy
import subprocess
import sys
import tomllib
from pathlib import Path
from typing import Final

import pytest

ROOT: Final = Path(__file__).resolve().parents[1]
FIXTURE: Final = ROOT / "tests/coverage/python_branch.json"
COMMAND: Final = [sys.executable, str(ROOT / "scripts/coverage.py"), "table", "--python-json"]
MUTATION_REPORT: Final = ROOT / "tests/coverage/mutation_sample.json"
CARGO_END_TIME: Final = "2026-01-01T00:00:00.123Z"
MUTMUT_CICD_REPORT: Final = {
    "killed": 2,
    "survived": 1,
    "no_tests": 2,
    "timeout": 1,
    "total": 6,
    "skipped": 0,
    "suspicious": 0,
    "check_was_interrupted_by_user": 0,
    "segfault": 0,
}


def normalized_run(tmp_path: Path, reports: dict[str, dict]) -> subprocess.CompletedProcess:
    command = [*COMMAND[:2], "normalize-mutation", "--scope", "sample", "--run-id", "test"]
    for index, (component, content) in enumerate(reports.items()):
        report = tmp_path / f"native-{index}.json"
        report.write_text(json.dumps(content))
        command.extend(["--report", component, str(report)])
    return subprocess.run(command, capture_output=True, text=True, check=False)


def test_mutation_score_drops_for_an_always_true_test(tmp_path):
    program = tmp_path / "test_shape.py"
    report = tmp_path / "mutation.json"
    scores = []
    for assertion, expected in (("assert sides() == 3", 1), ("assert True", 0)):
        outcomes = []
        for sides in (3, 40):
            program.write_text(
                f"def sides():\n    return {sides}\n\ndef test_sides():\n    {assertion}\n"
            )
            run = subprocess.run(
                [
                    sys.executable,
                    "-m",
                    "pytest",
                    "-q",
                    "--assert=plain",
                    "-p",
                    "no:cacheprovider",
                    program,
                ],
                cwd=tmp_path,
                capture_output=True,
                check=False,
            )
            outcomes.append(run.returncode)
        assert outcomes == [0, expected]
        # mutmut 3 stores the pytest process status, not a pre-computed score, in its .meta report.
        native = {"exit_code_by_key": {"shape.x_sides__mutmut_1": outcomes[1]}}
        normalized = normalized_run(tmp_path, {"py:sandbox": native})
        assert normalized.returncode == 0, normalized.stderr
        report.write_text(normalized.stdout)
        output = subprocess.check_output(
            [*COMMAND[:-1], "--mutation-json", report, "--json"], text=True
        )
        components = {row["id"]: row for row in json.loads(output)["components"]}
        scores.append(components["py:sandbox"]["mutation"]["score"])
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
        "rust:ragon-airgapped\t0\tunknown\tunknown\t3/4 (75.0%)",
        "rust:ragon-launcher:update\t0\tunknown\tunknown\t1/3 (33.3%)",
        "ts:desktop-ui:signin\t0\tunknown\tunknown\t2/2 (100.0%)",
        "py:audit\t0\tunknown\tunknown\tunknown",
        "py:config\t2\t10/11 (90.9%)\t3/4 (75.0%)\tunknown",
    ]:
        assert row in output.splitlines()
    components = json.loads(subprocess.check_output([*command, "--json"], text=True))["components"]
    airgap = next(row for row in components if row["id"] == "rust:ragon-airgapped")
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
    assert "rust:ragon-airgapped\t0\tunknown\tunknown\tunknown" in output
    components = json.loads(subprocess.check_output([*command, "--json"], text=True))["components"]
    scores = {row["id"]: row["mutation"] for row in components}
    assert scores["py:accounts"]["sample"] == 0
    assert scores["py:accounts"]["score"] is None
    assert scores["rust:ragon-airgapped"] is None


@pytest.mark.parametrize(
    ("change", "error"),
    [
        ("duplicate", "duplicate mutation measurement"),
        ("unknown", "unregistered mutation component"),
        ("boolean", "invalid coverage count"),
        ("wrong-tool", "invalid mutation tool or scope"),
        ("wrong-scope", "invalid mutation tool or scope"),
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
    elif change == "wrong-scope":
        record["mutation"]["scope"] = "everything"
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


def test_sandbox_has_one_row_with_coverage_and_mutation(tmp_path):
    data = json.loads(FIXTURE.read_text())
    data["files"] = {
        "dreamference/remote/cloud_task_sandbox.py": next(iter(data["files"].values())),
    }
    report = tmp_path / "python.json"
    report.write_text(json.dumps(data))
    without_mutation = rows(report)
    output = subprocess.check_output(
        [*COMMAND, report, "--mutation-json", MUTATION_REPORT, "--json"], text=True
    )
    measured = json.loads(output)["components"]
    assert [row["id"] for row in measured] == list(without_mutation)
    sandbox = next(row for row in measured if row["id"] == "py:sandbox")
    assert sandbox["totals"] == without_mutation["py:sandbox"]["totals"]
    assert sandbox["totals"]["lines"] == 5
    assert sandbox["mutation"]["score"] == 0.0
    assert without_mutation["py:remote"]["totals"] is None


def test_sibling_package_rows_keep_counts_and_share_mutation_ids():
    coverage = runpy.run_path(COMMAND[1])
    registry = tomllib.loads(coverage["REGISTRY"].read_text())
    rows = []
    for name, paths, metric in [
        ("rust:ragon-airgapped", ["src/lib.rs"], "branches"),
        ("rust:ragon-launcher", ["src/lib.rs", "src/update.rs"], "regions"),
        (
            "ts:desktop-ui",
            ["desktop/ui/src/app.ts", "desktop/ui/src/admin/pages/signin/signin.ts"],
            "branches",
        ),
    ]:
        files = [
            {"path": path, "lines": 5, "lines_covered": 4, metric: 2, f"{metric}_covered": 1}
            for path in paths
        ]
        rows.append(
            {
                "id": name,
                "files": files,
                "totals": coverage["totals"](files, True, metric),
                "mutation": None,
            }
        )
    coverage["register_rows"](rows, coverage["registered_components"](registry))
    coverage["add_mutation"](rows, json.loads(MUTATION_REPORT.read_text()))
    by_id = {row["id"]: row for row in rows}
    assert len(by_id) == len(rows)
    assert by_id["rust:ragon-airgapped"]["totals"]["lines"] == 5
    assert by_id["rust:ragon-airgapped"]["mutation"]["score"] == 0.75
    assert by_id["rust:ragon-launcher"]["totals"]["regions"] == 2
    assert by_id["rust:ragon-launcher:update"]["totals"]["regions_covered"] == 1
    assert by_id["rust:ragon-launcher:update"]["mutation"]["score"] == 1 / 3
    assert by_id["ts:desktop-ui"]["totals"]["lines"] == 5
    assert by_id["ts:desktop-ui:signin"]["totals"]["branches_covered"] == 1
    assert by_id["ts:desktop-ui:signin"]["mutation"]["score"] == 1.0


@pytest.mark.parametrize(
    ("records", "error"),
    [
        ('[{"id":"py:unregistered","mutation":null}]', "unregistered"),
        ('[{"mutation":null}]', "string id"),
        ("[null]", "component record"),
        ('[{"id":["py:accounts"],"mutation":null}]', "string id"),
        ('[{"id":"py:accounts"}]', "mutation"),
        ('[{"id":"py:accounts","mutation":null},{"id":"py:accounts","mutation":{}}]', "duplicate"),
        ('[{"id":"py:accounts","id":"py:remote","mutation":null}]', "duplicate JSON member"),
    ],
)
def test_mutation_report_validates_unmeasured_records(tmp_path, records, error):
    report = tmp_path / "invalid.json"
    report.write_text('{"schema":"coverage-run/1","components":' + records + "}")
    result = subprocess.run(
        [*COMMAND[:-1], "--mutation-json", report], capture_output=True, text=True, check=False
    )
    assert result.returncode == 2
    assert error in result.stderr
    assert not result.stdout


@pytest.mark.parametrize(
    ("extra", "error"),
    [
        ('"killed":0,"killed":2', "duplicate JSON member"),
        ('"mutants":3', "mutants must cover"),
        ('"mutants":4,"equivalent":1', "mutants must cover"),
        ('"mutants":"six"', "invalid coverage count"),
        ('"equivalent":-5', "invalid coverage count"),
        ('"equivalent":true', "invalid coverage count"),
        ('"survivors":-1', "invalid coverage count"),
        ('"survivors":2', "survivors exceeds"),
        ('"survivors":[{"path":"sample.py","line":0,"operator":"replace"}]', "survivor descriptor"),
    ],
)
def test_mutation_report_validates_optional_counts_and_duplicate_keys(tmp_path, extra, error):
    killed = "" if extra.startswith('"killed"') else '"killed":2,'
    record = (
        '{"id":"py:sandbox","mutation":{"tool":"mutmut","scope":"sample",'
        '"survived":1,"timeout":1,' + killed + extra + "}}"
    )
    report = tmp_path / "invalid.json"
    report.write_text('{"schema":"coverage-run/1","components":[' + record + "]}")
    result = subprocess.run(
        [*COMMAND[:-1], "--mutation-json", report], capture_output=True, text=True, check=False
    )
    assert result.returncode == 2
    assert error in result.stderr
    assert not result.stdout


def test_native_reports_normalize_all_three_tools(tmp_path):
    cargo = {
        "end_time": CARGO_END_TIME,
        "caught": 1,
        "missed": 1,
        "timeout": 1,
        "unviable": 1,
        "outcomes": [{"scenario": "Baseline", "summary": "Success"}]
        + [
            {"scenario": {"Mutant": {}}, "summary": status}
            for status in ("CaughtMutant", "Timeout", "MissedMutant", "Unviable")
        ],
        "total_mutants": 4,
    }
    stryker = {
        "schemaVersion": "2",
        "files": {
            "signin.ts": {
                "mutants": [
                    {"id": str(index), "status": status}
                    for index, status in enumerate(("Killed", "NoCoverage", "CompileError"))
                ]
            }
        },
    }
    native = {
        "py:sandbox": {"exit_code_by_key": {"m1": 36, "m2": 1, "m3": 5, "m4": 34, "m5": None}},
        "rust:ragon-airgapped": cargo,
        "ts:desktop-ui:signin": stryker,
    }
    result = normalized_run(tmp_path, native)
    assert result.returncode == 0, result.stderr
    report = json.loads(result.stdout)
    assert report["schema"] == "coverage-run/1"
    assert report["run_id"] == "test"
    scores = [row["mutation"] for row in report["components"]]
    assert [m["tool"] for m in scores] == ["mutmut", "cargo-mutants", "stryker"]
    assert [(m["killed"], m["timeout"], m["survived"], m["mutants"]) for m in scores] == [
        (1, 1, 1, 4),
        (1, 1, 1, 4),
        (1, 0, 1, 3),
    ]


@pytest.mark.parametrize(
    ("component", "native"),
    [
        ("py:sandbox", {"exit_code_by_key": {"mutant": True}}),
        ("py:sandbox", {"exit_code_by_key": {"mutant": 2}}),
        ("py:sandbox", {"exit_code_by_key": {"mutant": 35}}),
        ("py:sandbox", {"exit_code_by_key": {"mutant": -11}}),
        ("py:sandbox", {"exit_code_by_key": {"mutant": None}}),
        (
            "rust:ragon-airgapped",
            {
                "end_time": CARGO_END_TIME,
                "outcomes": [{"scenario": "Baseline", "summary": "Failure"}],
                "total_mutants": 0,
            },
        ),
        (
            "ts:desktop-ui:signin",
            {
                "schemaVersion": "2",
                "files": {
                    "signin.ts": {
                        "mutants": [{"id": "1", "status": "Pending"}],
                    }
                },
            },
        ),
    ],
)
def test_native_reports_reject_invalid_or_incomplete_runs(tmp_path, component, native):
    result = normalized_run(tmp_path, {component: native})
    assert result.returncode == 2
    assert not result.stdout


def test_mutmut_cicd_stats_count_no_tests_as_survivors(tmp_path):
    normalized = normalized_run(tmp_path, {"py:sandbox": MUTMUT_CICD_REPORT})
    assert normalized.returncode == 0, normalized.stderr
    report = tmp_path / "mutation.json"
    report.write_text(normalized.stdout)
    output = subprocess.check_output([*COMMAND[:-1], "--mutation-json", report], text=True)
    assert "py:sandbox\t0\tunknown\tunknown\t3/6 (50.0%)" in output.splitlines()


@pytest.mark.parametrize(
    ("field", "value", "total"),
    [
        ("check_was_interrupted_by_user", 1, 7),
        ("suspicious", 1, 7),
        ("segfault", 1, 7),
        ("skipped", 1, 7),
        ("check_was_interrupted_by_user", True, 6),
        ("suspicious", "bad", 6),
        ("segfault", -1, 6),
        ("skipped", -1, 6),
        ("total", 7, 7),
        ("total", 5, 5),
    ],
)
def test_mutmut_cicd_stats_reject_incomplete_or_inconsistent_counts(tmp_path, field, value, total):
    native = {**MUTMUT_CICD_REPORT, "total": total, field: value}
    result = normalized_run(tmp_path, {"py:sandbox": native})
    assert result.returncode == 2
    assert not result.stdout


@pytest.mark.parametrize(
    "fields",
    [
        {},
        {"end_time": None},
        {"end_time": True},
        {"end_time": "2026-01-01"},
        {"end_time": "2026-01-01T00:00:00"},
        {"end_time": "2026-02-31T00:00:00Z"},
        {"end_time": CARGO_END_TIME, "caught": 0},
        {"end_time": CARGO_END_TIME, "missed": 99},
        {"end_time": CARGO_END_TIME, "timeout": 1},
        {"end_time": CARGO_END_TIME, "unviable": 1},
        {"end_time": CARGO_END_TIME, "caught": True},
        {"end_time": CARGO_END_TIME, "unviable": -1},
    ],
)
def test_cargo_mutants_reject_incomplete_or_inconsistent_runs(tmp_path, fields):
    native = {
        "outcomes": [
            {"scenario": "Baseline", "summary": "Success"},
            {"scenario": {"Mutant": {}}, "summary": "CaughtMutant"},
        ],
        "total_mutants": 1,
        **fields,
    }
    result = normalized_run(tmp_path, {"rust:ragon-airgapped": native})
    assert result.returncode == 2
    assert not result.stdout
