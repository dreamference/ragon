"""Offline component totals from two small programs measured by coverage.py 7.17."""

import json
import subprocess
import sys
from pathlib import Path
from typing import Final

ROOT: Final = Path(__file__).resolve().parents[1]
FIXTURE: Final = ROOT / "tests/coverage/python_branch.json"
COMMAND: Final = [sys.executable, str(ROOT / "scripts/coverage.py"), "table", "--python-json"]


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
