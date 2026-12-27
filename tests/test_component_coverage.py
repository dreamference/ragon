"""Offline component totals from a Python recording and synthetic Rust reports."""

import json
import runpy
import shutil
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
    assert measured == {
        "rust:ragon-launcher:update\t0\tunknown\tunknown\tunknown",
        *(f"{crate}\t2\t12/20 (60.0%)\t{expected}\tunknown" for crate in crates),
    }


@pytest.mark.parametrize("metric", ["regions", "branches"])
def test_rust_updater_is_reported_apart_from_the_launcher(tmp_path, metric):
    write_rust_reports(tmp_path, "ragon-rs")
    (tmp_path / "ragon-launcher.json").write_text(
        llvm_report("ragon-rs/src/lib.rs", "ragon-rs/src/update.rs")
    )
    command = [*TABLE, "--rust-json", tmp_path, "--rust-metric", metric, "--json"]
    data = json.loads(subprocess.check_output(command, text=True))
    components = {row["id"]: row for row in data["components"]}
    for name, path in (
        ("rust:ragon-launcher", "src/lib.rs"),
        ("rust:ragon-launcher:update", "src/update.rs"),
    ):
        assert [file["path"] for file in components[name]["files"]] == [path]
        assert components[name]["totals"]["lines"] == 10
        assert components[name]["totals"][metric] == {"regions": 8, "branches": 4}[metric]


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


def test_rust_shared_test_code_outside_src_is_not_counted(tmp_path):
    """`#[path = "../test_home.rs"]` is recorded as `src/../test_home.rs`, outside `src/`."""
    write_rust_reports(tmp_path, "ragon-rs")
    (tmp_path / "ragon-airgapped.json").write_text(
        llvm_report("ragon-rs/airgapped/src/lib.rs", "ragon-rs/airgapped/src/../test_home.rs")
    )
    output = subprocess.check_output([*TABLE, "--rust-json", tmp_path], text=True).splitlines()
    assert "rust:ragon-airgapped\t1\t6/10 (60.0%)\t5/8 (62.5%)\tunknown" in output


def test_the_recorded_rust_run_shows_every_recorded_crate(tmp_path):
    """`tests/coverage/rust/`: a `cargo llvm-cov` run of every crate's own tests.

    A crate added after the recording gets a stand-in here, so adding one needs no new recording.
    """
    recorded = ROOT / "tests/coverage/rust"
    write_rust_reports(tmp_path, "ragon-rs")
    shutil.copytree(recorded, tmp_path, dirs_exist_ok=True)
    output = subprocess.check_output([*TABLE, "--rust-json", tmp_path], text=True).splitlines()
    rows = {line.split("\t")[0]: line.split("\t")[1:4] for line in output}
    names = [report.stem for report in recorded.glob("*.json")]
    assert len(names) >= 33
    for name in names:
        files, lines, regions = rows[f"rust:{name}"]
        assert int(files) > 0
        assert "%" in lines and "%" in regions, name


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
    assert components.keys() == measured | {excluded, "rust:ragon-launcher:update"}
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
        "rust:ragon-launcher:update",
        "rust:ragon-masking",
        "rust:ragon-node-locator",
        "rust:ragon-primary-store",
        "rust:ragon-remote-node",
        "rust:ragon-safegit",
        "rust:ragon-same-file",
        "rust:ragon-deny-read",
        "rust:ragon-sandbox-network",
        "rust:ragon-telemetry-export",
        "rust:ragon-telemetry-store",
        "rust:ragon-update-rollback",
        "rust:ragon-views",
        "rust:ragon-web-server",
        "rust:ragon-whole-write",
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


def test_the_recorded_mutation_runs_score_each_security_component():
    """`tests/coverage/mutation_security.json`: real runs, unlike the synthetic sample."""
    recorded = ROOT / "tests/coverage/mutation_security.json"
    output = subprocess.check_output([*TABLE, "--mutation-json", recorded, "--json"], text=True)
    rows = {row["id"]: row["mutation"] for row in json.loads(output)["components"]}
    for name, scope in (
        ("py:sandbox", "full"),
        ("rust:ragon-airgapped", "full"),
        ("rust:ragon-launcher:update", "sample"),
        ("ts:desktop-ui:signin", "full"),
    ):
        assert rows[name]["scope"] == scope
        assert rows[name]["killed"] > 0
        assert 0 < rows[name]["score"] < 1, name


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


@pytest.mark.parametrize(
    ("metric", "with_python", "heading"),
    [
        ("regions", False, "TypeScript branches / Rust regions"),
        ("regions", True, "Python and TypeScript branches / Rust regions"),
        ("branches", False, "Branches"),
    ],
)
def test_heading_names_the_metric_of_the_typescript_rows(tmp_path, metric, with_python, heading):
    write_rust_reports(tmp_path, "ragon-rs")
    counts = {"lines": {"total": 20, "covered": 15}, "branches": {"total": 6, "covered": 3}}
    summary = tmp_path / "typescript" / "coverage-summary.json"
    summary.parent.mkdir()
    summary.write_text(json.dumps({"total": counts, "/work/desktop/ui/src/a.ts": counts}))
    command = [*TABLE, "--rust-json", tmp_path, "--rust-metric", metric]
    command += ["--ts-json", f"ts:desktop-ui={summary}"]
    if with_python:
        command += ["--python-json", FIXTURE]
    table = subprocess.check_output(command, text=True).splitlines()
    assert table[0].split("\t")[3] == f"{heading} (covered/total)"
    assert "ts:desktop-ui\t1\t15/20 (75.0%)\t3/6 (50.0%)\tunknown" in table
