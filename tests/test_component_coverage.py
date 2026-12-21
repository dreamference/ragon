"""Offline component totals from a Python recording and synthetic Rust reports."""

import json
import runpy
import subprocess
import sys
import tomllib
from pathlib import Path, PurePosixPath
from typing import Final

import pytest

ROOT: Final = Path(__file__).resolve().parents[1]
FIXTURE: Final = ROOT / "tests/coverage/python_branch.json"
TABLE: Final = [sys.executable, str(ROOT / "scripts/coverage.py"), "table"]
COMMAND: Final = [*TABLE, "--python-json"]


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


def llvm_report(*filenames: str) -> str:
    """Make an LLVM summary with distinct branch and region counts."""
    summary = {
        "lines": {"count": 10, "covered": 6},
        "branches": {"count": 4, "covered": 1},
        "regions": {"count": 8, "covered": 5},
    }
    return json.dumps(
        {
            "type": "llvm.coverage.json.export",
            "version": "2.0.1",
            "data": [{"files": [{"filename": name, "summary": summary} for name in filenames]}],
        }
    )


def test_rust_report_requires_each_crate(tmp_path, monkeypatch):
    build_rows = runpy.run_path(COMMAND[1])["rust_rows"]
    source = tmp_path / "source"
    leaf = source / "leaf"
    leaf.mkdir(parents=True)
    (source / "Cargo.toml").write_text('[package]\nname = "ragon-launcher"\n')
    (leaf / "Cargo.toml").write_text('[package]\nname = "ragon-airgapped"\n')
    monkeypatch.setitem(build_rows.__globals__, "RUST_ROOT", source)
    (tmp_path / "ragon-launcher.json").write_text(llvm_report("ragon-rs/src/lib.rs"))

    with pytest.raises(ValueError, match="missing Rust coverage reports: ragon-airgapped"):
        build_rows(tmp_path, PurePosixPath("ragon-rs"), "branches")

    (leaf / "Cargo.toml").write_text('[package]\nname = "ragon-new-leaf"\n')
    (tmp_path / "ragon-new-leaf.json").write_text(llvm_report("ragon-rs/leaf/src/lib.rs"))
    with pytest.raises(ValueError, match="unregistered Rust crate: ragon-new-leaf"):
        build_rows(tmp_path, PurePosixPath("ragon-rs"), "branches")


def write_rust_reports(directory: Path, source_root: str) -> set[str]:
    """Record two source files and two out-of-scope files for every measured crate."""
    source = ROOT / "ragon-rs"
    manifests = (source / "Cargo.toml", *source.glob("*/Cargo.toml"))
    crates = set()
    for manifest in manifests:
        name = tomllib.loads(manifest.read_text())["package"]["name"]
        if name == "ragon-test-home-macros":
            continue
        prefix = PurePosixPath(source_root.replace("\\", "/")) / manifest.parent.relative_to(source)
        paths = [
            str(prefix / relative)
            for relative in (
                "src/lib.rs",
                "src/other.rs",
                "tests/integration.rs",
                "other-crate/src/lib.rs",
            )
        ]
        if "\\" in source_root:
            paths = [path.replace("/", "\\") for path in paths]
        (directory / f"{name}.json").write_text(llvm_report(*paths))
        crates.add(f"rust:{name}")
    return crates


@pytest.mark.parametrize(
    ("metric", "heading", "expected"),
    [
        ("branches", "Branches", "2/8 (25.0%)"),
        ("regions", "Python branches / Rust regions", "10/16 (62.5%)"),
    ],
)
def test_rust_reports_join_python_table(tmp_path, metric, heading, expected):
    crates = write_rust_reports(tmp_path, "/recording/ragon")
    table = subprocess.check_output(
        [
            *COMMAND,
            FIXTURE,
            "--rust-json",
            tmp_path,
            "--rust-source-root",
            "/recording/ragon",
            "--rust-metric",
            metric,
        ],
        text=True,
    ).splitlines()
    assert table[0].split("\t")[3] == f"{heading} (covered/total)"
    assert "py:config\t2\t10/11 (90.9%)\t3/4 (75.0%)\tunknown" in table
    assert "rust:ragon-test-home-macros\t0\texcluded\texcluded\tunknown" in table
    measured = {line for line in table if line.startswith("rust:") and "\texcluded\t" not in line}
    assert measured == {f"{crate}\t2\t12/20 (60.0%)\t{expected}\tunknown" for crate in crates}


@pytest.mark.parametrize(
    ("replacement", "message"),
    [
        (None, "missing Rust coverage reports: ragon-airgapped"),
        (
            llvm_report("ragon-rs/airgapped/tests/lib.rs"),
            "no Rust source coverage for ragon-airgapped",
        ),
        (
            llvm_report("ragon-rs/airgapped/src/lib.rs").replace(
                "llvm.coverage.json.export", "other"
            ),
            "expected a single LLVM coverage export",
        ),
        (
            '{"type":"llvm.coverage.json.export","data":[{},{}]}',
            "expected a single LLVM coverage export",
        ),
        (
            '{"type":"llvm.coverage.json.export","data":{"0":{}}}',
            "expected a single LLVM coverage export",
        ),
        (
            '{"type":"llvm.coverage.json.export","data":[{"files":{}}]}',
            "expected an LLVM coverage file list",
        ),
        (
            llvm_report("ragon-rs/airgapped/src/lib.rs").replace('"covered": 6', '"covered": 11'),
            "covered lines exceeds total",
        ),
        (
            llvm_report("ragon-rs/airgapped/src/lib.rs").replace('"count": 10', '"count": -1'),
            "invalid coverage count",
        ),
        (
            llvm_report("ragon-rs/airgapped/src/lib.rs").replace('"count": 10', '"count": true'),
            "invalid coverage count",
        ),
        (
            llvm_report("ragon-rs/airgapped/src/lib.rs").replace(
                '"count": 10', '"count": 100, "count": 10'
            ),
            "duplicate JSON key: count",
        ),
        (llvm_report("ragon-rs/airgapped/src/lib.rs/"), "expected a Rust report file path"),
        (
            llvm_report("ragon-rs/airgapped/src/foo.rs/bar.rs", "ragon-rs/airgapped/src/foo.rs"),
            "Rust report file path has a file ancestor",
        ),
        (
            llvm_report(
                "ragon-rs/airgapped/src/lib.rs", "ragon-rs/elsewhere/../airgapped/src/lib.rs"
            ),
            "invalid Rust path with parent segment",
        ),
        (
            llvm_report("ragon-rs/airgapped/src/lib.rs", r"ragon-rs\airgapped\src\lib.rs"),
            "duplicate Rust report file path",
        ),
    ],
    ids=[
        "missing",
        "no-source",
        "type",
        "multiple-exports",
        "export-object",
        "file-list",
        "excess-covered",
        "negative",
        "bool",
        "duplicate-key",
        "directory",
        "file-ancestor",
        "parent-segment",
        "duplicate-path",
    ],
)
def test_rust_cli_rejects_bad_reports_without_partial_output(tmp_path, replacement, message):
    write_rust_reports(tmp_path, "ragon-rs")
    report = tmp_path / "ragon-airgapped.json"
    if replacement is None:
        report.unlink()
    else:
        report.write_text(replacement)
    result = subprocess.run(
        [*COMMAND, FIXTURE, "--rust-json", tmp_path], capture_output=True, text=True, check=False
    )
    assert result.returncode == 2
    assert result.stdout == ""
    assert message in result.stderr


def test_rust_only_table_and_json_with_windows_source_root(tmp_path):
    source_root = r"C:\work\ragon-rs"
    measured = write_rust_reports(tmp_path, source_root)
    command = [*TABLE, "--rust-json", tmp_path, "--rust-source-root", source_root]
    output = subprocess.check_output(command, text=True).splitlines()
    assert output[0].split("\t")[3] == "Rust regions (covered/total)"
    assert "rust:ragon-airgapped\t2\t12/20 (60.0%)\t10/16 (62.5%)\tunknown" in output

    data = json.loads(subprocess.check_output([*command, "--json"], text=True))
    assert data["scope"] == "reported Rust files (regions)"
    components = {row["id"]: row for row in data["components"]}
    excluded = "rust:ragon-test-home-macros"
    assert components.keys() == measured | {excluded}
    assert all(row["class"] in {"S", "P", "T"} for row in components.values())
    assert components[excluded] == {
        "id": excluded,
        "class": "T",
        "exclusion": "test helper",
        "files": [],
        "totals": None,
        "mutation": None,
    }
    assert {name for name, row in components.items() if row["class"] == "S"} == {
        "rust:ragon-airgapped",
        "rust:ragon-masking",
        "rust:ragon-node-locator",
        "rust:ragon-remote-node",
        "rust:ragon-safegit",
        "rust:ragon-web-server",
    }
    launcher = components["rust:ragon-launcher"]
    assert launcher["class"] == "P"
    assert {file["path"] for file in launcher["files"]} == {"src/lib.rs", "src/other.rs"}
    assert launcher["totals"] == {
        "lines": 20,
        "lines_covered": 12,
        "regions": 16,
        "regions_covered": 10,
    }
