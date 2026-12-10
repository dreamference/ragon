"""The conformance runner (specs/DREAMFERENCE_RAGON_REMOTE_SESSIONS.md §10 and §14.4, row RS12).

Stand-in executors only: nothing here starts the commands of the manifest, a node or the network.
"""

import json
import re
import sys
from pathlib import Path
from types import SimpleNamespace

import pytest

sys.path.insert(0, str(Path(__file__).resolve().parent.parent / "scripts"))
import remote_conformance as rc

SPEC = Path(__file__).resolve().parent.parent / "specs" / "DREAMFERENCE_RAGON_REMOTE_SESSIONS.md"


@pytest.fixture(autouse=True)
def host(monkeypatch):
    """Simulate the hardware and OS locally, including on a different physical test host."""

    def select(os_name, arch="x86_64"):
        monkeypatch.setattr(rc.sys, "platform", os_name)
        monkeypatch.setattr(rc, "_platform", SimpleNamespace(machine=lambda: arch))

    select("linux")
    return select


def _ok(argv, cwd, timeout):
    return rc.Outcome(0, [])


def _bad(argv, cwd, timeout):
    return rc.Outcome(1, ["FAILED tests/x.py::t - boom", "1 failed"])


def test_manifest_names_exactly_the_spec_tests():
    spec = SPEC.read_text(encoding="utf-8")
    ids = re.findall(r"^\| (T\d+) \|", spec, flags=re.M)
    assert ids == list(rc.TESTS) == list(rc.MANIFEST)
    assert rc.PLATFORMS == ("dgx-spark", "linux-amd", "windows-amd", "windows-rtx", "macos")


def test_every_cell_is_in_the_matrix_and_unavailable_platforms_are_skipped_with_a_reason():
    m = rc.run_matrix(("linux-amd",), execute=_ok)
    assert set(m) == set(rc.TESTS)
    for row in m.values():
        assert set(row) == set(rc.PLATFORMS)
        for plat in ("windows-amd", "windows-rtx", "macos", "dgx-spark"):
            assert row[plat].status == "skipped" and row[plat].detail
    assert m["T13"]["linux-amd"].status == "pass"
    assert m["T17"]["linux-amd"].status == "pass"


def test_a_test_with_no_file_in_the_tree_is_missing_and_red_not_skipped():
    m = rc.run_matrix(("linux-amd",), execute=_ok)
    assert m["T4"]["linux-amd"].status == "missing"
    assert "RS9" in m["T4"]["linux-amd"].detail
    assert rc.verdict(m) == "red"


def test_a_failing_command_is_a_fail_with_its_tail_and_binds_to_one_platform():
    calls = []

    def bad(argv, cwd, timeout):
        calls.append(argv)
        return _bad(argv, cwd, timeout)

    m = rc.run_matrix(("dgx-spark", "linux-amd"), only=("T13",), execute=bad)
    assert m["T13"]["dgx-spark"].status == "fail"
    assert m["T13"]["dgx-spark"].tail[-1] == "1 failed"
    assert m["T13"]["linux-amd"].status == "skipped"
    assert len(calls) == 1
    assert rc.verdict(m) == "red"


def test_one_local_pass_never_fills_a_second_linux_column_and_a_host_stays_skipped():
    calls = []

    def ok(argv, cwd, timeout):
        calls.append(argv)
        return _ok(argv, cwd, timeout)

    m = rc.run_matrix(("linux-amd", "dgx-spark"), only=("T13", "T17"), execute=ok)
    for t in ("T13", "T17"):
        assert m[t]["linux-amd"].status == "pass"
        assert m[t]["dgx-spark"].status == "skipped"
        assert "no dgx-spark machine" in m[t]["dgx-spark"].detail
    assert len(calls) == 2


def _report(tmp_path, plat, status="pass", here=None):
    cell = {"status": status, "detail": "exit 0", "seconds": 1.0, "tail": []}
    data = {"here": here or [plat], "tests": {"T13": {"cells": {plat: cell}}}}
    f = tmp_path / f"{plat}.json"
    f.write_text(json.dumps(data), encoding="utf-8")
    return f


def test_another_column_is_filled_only_from_that_platforms_own_report(tmp_path):
    f = _report(tmp_path, "dgx-spark")
    plat, cells = rc.load_import(f)
    m = rc.run_matrix(("linux-amd",), only=("T13",), execute=_ok, imported={plat: cells})
    assert m["T13"]["dgx-spark"].status == "pass"
    assert m["T13"]["windows-amd"].status == "skipped"
    # a report from a multi-platform run, or for an unknown platform, is refused
    with pytest.raises(ValueError):
        rc.load_import(_report(tmp_path, "dgx-spark", here=["dgx-spark", "linux-amd"]))
    with pytest.raises(ValueError):
        rc.load_import(_report(tmp_path, "dgx-spark", here=["amiga"]))
    # an imported failure is red
    plat, cells = rc.load_import(_report(tmp_path, "dgx-spark", status="fail"))
    m = rc.run_matrix(("linux-amd",), only=("T13",), execute=_ok, imported={plat: cells})
    assert rc.verdict(m) == "red"


def test_main_refuses_several_here_platforms_and_bad_imports(tmp_path):
    assert rc.main(["--here", "linux-amd,dgx-spark"], execute=_ok) == rc.ERROR
    assert (
        rc.main(["--here", "linux-amd", "--import", str(tmp_path / "nope")], execute=_ok)
        == rc.ERROR
    )
    junk = tmp_path / "j.json"
    junk.write_text("[]", encoding="utf-8")
    assert rc.main(["--here", "linux-amd", "--import", str(junk)], execute=_ok) == rc.ERROR


def test_a_node_needing_test_is_skipped_never_green():
    m = rc.run_matrix(("linux-amd",), only=("T14",), execute=_ok)
    assert m["T14"]["linux-amd"].status == "skipped"
    assert "node set" in m["T14"]["linux-amd"].detail
    assert rc.verdict(m) == "incomplete"


def _full(status="pass"):
    return {t: {p: rc.Cell(status) for p in rc.PLATFORMS} for t in rc.TESTS}


def test_verdict_green_needs_every_cell_of_the_whole_matrix_to_pass():
    cell = rc.Cell
    assert rc.verdict(_full()) == "green"
    full = _full()
    full["T9"]["macos"] = cell("skipped")
    assert rc.verdict(full) == "incomplete"
    full["T9"]["macos"] = cell("missing")
    assert rc.verdict(full) == "red"


def test_a_passing_subset_or_an_empty_matrix_is_never_green():
    cell = rc.Cell
    assert rc.verdict({"T1": {"a": cell("pass"), "b": cell("pass")}}) == "incomplete"
    assert rc.verdict({t: {"linux-amd": rc.Cell("pass")} for t in rc.TESTS}) == "incomplete"
    only = {"T13": {p: rc.Cell("pass") for p in rc.PLATFORMS}}
    assert rc.verdict(only) == "incomplete"
    missing_t = _full()
    del missing_t["T18"]
    assert rc.verdict(missing_t) == "incomplete"
    assert rc.verdict({}) == "incomplete"


def test_the_manifest_files_that_exist_are_real_pytest_targets():
    root = Path(__file__).resolve().parent.parent
    for t, spec in rc.MANIFEST.items():
        if spec.argv:
            assert spec.files, t
            targets = {arg.partition("::")[0] for arg in spec.argv}
            assert set(spec.files) <= targets, t
            if t == "T15" and not (root / spec.files[0]).exists():
                assert spec.files == ("tests/test_model_gate_relay.py",)
                assert (
                    rc.run_matrix(("linux-amd",), only=(t,), execute=_ok)[t]["linux-amd"].status
                    == rc.MISSING
                )
            else:
                assert all((root / f).is_file() for f in spec.files), t


def test_the_command_runs_with_the_interpreter_in_the_repo_root(tmp_path):
    seen = {}

    def spy(argv, cwd, timeout):
        seen.update(argv=list(argv), cwd=cwd, timeout=timeout)
        return rc.Outcome(0, [])

    rc.run_matrix(("linux-amd",), only=("T17",), execute=spy)
    assert seen["argv"][0] == sys.executable
    assert seen["cwd"] == rc.ROOT and seen["timeout"] == rc.DEFAULT_TIMEOUT_S


def test_dry_run_starts_nothing():
    def boom(argv, cwd, timeout):
        raise AssertionError("started")

    m = rc.run_matrix(("linux-amd",), only=("T13",), execute=boom, dry_run=True)
    assert m["T13"]["linux-amd"].status == "skipped"


def test_the_real_executor_reports_exit_code_tail_and_timeout(tmp_path):
    out = rc.run_command([sys.executable, "-c", "print('a'); raise SystemExit(3)"], tmp_path, 30)
    assert out.code == 3 and out.tail == ["a"]
    out = rc.run_command([sys.executable, "-c", "import time; time.sleep(5)"], tmp_path, 1)
    assert out.code == 124
    assert rc.run_command(["/nonexistent-binary-x"], tmp_path, 5).code == 127


def test_main_writes_one_report_with_every_t_and_platform_and_no_repo_path(tmp_path, capsys):
    code = rc.main(["--here", "linux-amd", "--out", str(tmp_path)], execute=_ok)
    assert code == rc.OPEN
    md = (tmp_path / "conformance.md").read_text(encoding="utf-8")
    data = json.loads((tmp_path / "conformance.json").read_text(encoding="utf-8"))
    for t in rc.TESTS:
        assert f"| {t} |" in md and t in data["tests"]
        assert set(data["tests"][t]["cells"]) == set(rc.PLATFORMS)
    assert str(rc.ROOT) not in md + json.dumps(data)
    assert data["verdict"] == "red"
    assert capsys.readouterr().out.startswith("# Remote sessions conformance")


def test_main_exit_zero_only_when_green_with_every_platform_reporting(monkeypatch, tmp_path, host):
    monkeypatch.setattr(
        rc, "MANIFEST", {t: rc.Spec("x", "RS0", argv=("{python}",)) for t in rc.TESTS}
    )
    imports = []
    for plat, os_name in zip(rc.PLATFORMS[1:], ("linux", "win32", "win32", "darwin"), strict=True):
        host(os_name)
        assert rc.main(["--here", plat, "--out", str(tmp_path / plat)], execute=_ok) == rc.OPEN
        imports += ["--import", str(tmp_path / plat / "conformance.json")]
    host("linux", "aarch64")
    assert rc.main(["--here", "dgx-spark", *imports], execute=_ok) == rc.OK
    # a subset run is never exit 0, even all green
    assert rc.main(["--here", "dgx-spark", "--only", "T1", *imports], execute=_ok) == rc.OPEN


@pytest.mark.parametrize("flag", [["--here", "amiga"], ["--only", "T19"]])
def test_unknown_names_are_refused(flag):
    assert rc.main(flag, execute=_ok) == rc.ERROR


def _cell_report(tmp_path, cell, plat="dgx-spark"):
    data = {"here": [plat], "tests": {"T13": {"cells": {plat: cell}}}}
    f = tmp_path / f"{plat}-cell.json"
    f.write_text(json.dumps(data), encoding="utf-8")
    return f


@pytest.mark.parametrize("status", ["missing", "skipped"])
def test_an_imported_missing_or_skipped_cell_keeps_its_status_and_detail(tmp_path, status):
    cell = {"status": status, "detail": "test file absent: x", "seconds": 0.0, "tail": []}
    plat, cells = rc.load_import(_cell_report(tmp_path, cell))
    assert cells["T13"].status == status and cells["T13"].detail == "test file absent: x"
    m = rc.run_matrix(("linux-amd",), only=("T13",), execute=_ok, imported={plat: cells})
    assert m["T13"]["dgx-spark"].status == status
    assert m["T13"]["dgx-spark"].detail == "test file absent: x"


def test_a_red_single_host_report_stays_red_through_import_and_aggregation(tmp_path):
    cell = {"status": "missing", "detail": "row not landed", "seconds": 0.0, "tail": []}
    f = _cell_report(tmp_path, cell)
    plat, cells = rc.load_import(f)
    m = rc.run_matrix(("linux-amd",), only=("T13",), execute=_ok, imported={plat: cells})
    assert rc.verdict(m) == "red"
    out = tmp_path / "out"
    args = ["--here", "linux-amd", "--only", "T13", "--import", str(f), "--out", str(out)]
    assert rc.main(args, execute=_ok) == rc.OPEN
    assert json.loads((out / "conformance.json").read_text())["verdict"] == "red"


@pytest.mark.parametrize(
    "cell",
    [
        {"status": "pass", "seconds": "fast"},
        {"status": "pass", "seconds": [1]},
        {"status": "pass", "seconds": True},
        {"status": "fail", "tail": 5},
        {"status": "fail", "tail": [1, 2]},
        {"status": "fail", "detail": {"a": 1}},
        {"status": "weird"},
        {"status": ["pass"]},
        "pass",
        None,
        {"status": "pass", "seconds": 10**400},
        {"status": "pass", "seconds": -(10**400)},
        {"status": "pass", "seconds": -1},
    ],
)
def test_a_malformed_imported_cell_is_a_bad_import_exit_never_a_traceback(tmp_path, cell):
    f = _cell_report(tmp_path, cell)
    with pytest.raises(ValueError):
        rc.load_import(f)
    assert rc.main(["--here", "linux-amd", "--import", str(f)], execute=_ok) == rc.ERROR


def test_a_non_object_tests_or_body_is_refused_at_the_import_exit(tmp_path):
    f = tmp_path / "t.json"
    f.write_text(json.dumps({"here": ["dgx-spark"], "tests": []}), encoding="utf-8")
    assert rc.main(["--here", "linux-amd", "--import", str(f)], execute=_ok) == rc.ERROR
    f.write_text(json.dumps({"here": ["dgx-spark"], "tests": {"T13": 3}}), encoding="utf-8")
    assert rc.main(["--here", "linux-amd", "--import", str(f)], execute=_ok) == rc.ERROR


@pytest.mark.parametrize("literal", ["Infinity", "-Infinity", "NaN"])
def test_a_non_finite_seconds_literal_is_a_bad_import_exit(tmp_path, literal):
    f = tmp_path / "inf.json"
    f.write_text(
        '{"here": ["dgx-spark"], "tests": {"T13": {"cells": {"dgx-spark": '
        '{"status": "pass", "seconds": ' + literal + "}}}}}",
        encoding="utf-8",
    )
    with pytest.raises(ValueError):
        rc.load_import(f)
    assert rc.main(["--here", "linux-amd", "--import", str(f)], execute=_ok) == rc.ERROR


def test_a_huge_integer_seconds_report_exits_through_the_bad_import_handler(tmp_path, capsys):
    cell = {"status": "pass", "seconds": 10**400, "tail": []}
    f = _cell_report(tmp_path, cell)
    assert rc.main(["--here", "linux-amd", "--import", str(f)], execute=_ok) == rc.ERROR
    assert "bad --import" in capsys.readouterr().err


def test_a_null_platform_cell_is_refused_but_an_absent_key_is_not(tmp_path):
    with pytest.raises(ValueError):
        rc.load_import(_cell_report(tmp_path, None))
    f = tmp_path / "absent.json"
    f.write_text(
        json.dumps({"here": ["dgx-spark"], "tests": {"T13": {"cells": {}}}}), encoding="utf-8"
    )
    assert rc.load_import(f) == ("dgx-spark", {})


def test_non_object_cells_are_refused_at_the_import_exit(tmp_path):
    f = tmp_path / "c.json"
    f.write_text(
        json.dumps({"here": ["dgx-spark"], "tests": {"T13": {"cells": [1]}}}), encoding="utf-8"
    )
    assert rc.main(["--here", "linux-amd", "--import", str(f)], execute=_ok) == rc.ERROR


@pytest.mark.parametrize(
    "tests", [None, {"T13": {}}, {"T13": {"cells": {"typo": {}}}}, {"T19": {}}]
)
def test_malformed_report_structure_stops_before_execution(tmp_path, tests):
    report = tmp_path / "source.json"
    data = {"here": ["dgx-spark"]}
    if tests is not None:
        data["tests"] = tests
    report.write_text(json.dumps(data), encoding="utf-8")
    assert rc.main(["--here", "linux-amd", "--import", str(report)], execute=_ok) == rc.ERROR


@pytest.mark.parametrize(
    "contents",
    [
        '{"here":["dgx-spark"],"tests":{"T13":{"cells":{"dgx-spark":{"status":"fail","status":"pass"}}}}}',
        '{"here":["linux-amd"],"here":["dgx-spark"],"tests":{}}',
        "[" * 20000 + "]" * 20000,
    ],
    ids=["duplicate-status", "duplicate-source", "deeply-nested"],
)
def test_ambiguous_or_unreadable_report_is_a_bad_import(tmp_path, contents):
    report = tmp_path / "source.json"
    report.write_text(contents, encoding="utf-8")
    assert rc.main(["--here", "linux-amd", "--import", str(report)], execute=_ok) == rc.ERROR


@pytest.mark.parametrize("bad_text", [{"detail": "\ud800"}, {"tail": ["\udfff"]}])
def test_imported_diagnostics_must_be_writable_as_utf8(tmp_path, bad_text):
    report = _cell_report(tmp_path, {"status": "missing", **bad_text})
    out = tmp_path / "reports"
    assert (
        rc.main(["--here", "linux-amd", "--import", str(report), "--out", str(out)], execute=_ok)
        == rc.ERROR
    )
    assert not out.exists()


@pytest.mark.parametrize(
    "os_name,arch", [("freebsd", "x86_64"), ("win32", "AMD64"), ("linux", "riscv64")]
)
def test_unknown_or_ambiguous_host_needs_an_explicit_platform(monkeypatch, os_name, arch):
    monkeypatch.setattr(rc.sys, "platform", os_name)
    monkeypatch.setattr(rc._platform, "machine", lambda: arch)
    assert rc.main(["--only", "T13"], execute=_ok) == rc.ERROR


def test_t10_runs_the_front_door_suite():
    matrix = rc.run_matrix(("linux-amd",), only=("T10",), execute=_bad)
    assert matrix["T10"]["linux-amd"].status == rc.FAIL


def test_t15_requires_the_relay_suite(tmp_path):
    target = tmp_path / "tests/test_model_gate_relay.py"
    assert (
        rc.run_matrix(("linux-amd",), only=("T15",), root=tmp_path, execute=_ok)["T15"][
            "linux-amd"
        ].status
        == rc.MISSING
    )
    target.parent.mkdir()
    target.touch()
    matrix = rc.run_matrix(("linux-amd",), only=("T15",), root=tmp_path, execute=_bad)
    assert matrix["T15"]["linux-amd"].status == rc.FAIL


@pytest.mark.parametrize("mark", ["skip", "xfail"])
def test_a_pytest_suite_with_an_unproved_check_cannot_pass(tmp_path, mark):
    target = tmp_path / "test_checks.py"
    target.write_text(
        f"import pytest\ndef test_ran(): pass\n@pytest.mark.{mark}\ndef test_other(): assert False\n",
        encoding="utf-8",
    )
    out = rc.run_command([sys.executable, *rc._PY[1:], str(target)], rc.ROOT, 30)
    assert out.code != 0


def test_complete_pytest_suite_can_pass(tmp_path):
    target = tmp_path / "test_checks.py"
    target.write_text("def test_ran(): pass", encoding="utf-8")
    out = rc.run_command([sys.executable, *rc._PY[1:], str(target)], rc.ROOT, 30)
    assert out.code == 0, out.tail


@pytest.mark.parametrize("claimed", ["windows-rtx", "dgx-spark", "macos"])
def test_linux_report_cannot_claim_an_incompatible_platform(tmp_path, claimed):
    assert (
        rc.main(["--here", claimed, "--only", "T13", "--out", str(tmp_path)], execute=_ok)
        == rc.ERROR
    )
    assert not (tmp_path / "conformance.json").exists()


@pytest.mark.parametrize("flag", [["--only", ""], ["--only", "T13,"], ["--here", "linux-amd,"]])
def test_empty_selector_is_refused(flag):
    assert rc.main(flag, execute=_ok) == rc.ERROR


def test_saved_platform_evidence_can_be_combined_without_a_local_run(tmp_path):
    def unexpected(*args):
        pytest.fail("the aggregate executed a command")

    args = ["--aggregate", "--out", str(tmp_path / "out")]
    for plat in rc.PLATFORMS:
        source = tmp_path / f"{plat}.json"
        tests = {t: {"cells": {plat: {"status": "pass"}}} for t in rc.TESTS}
        source.write_text(json.dumps({"here": [plat], "tests": tests}), encoding="utf-8")
        args += ["--import", str(source)]
    assert rc.main(args[:-2], execute=unexpected) == rc.OPEN
    assert rc.main(args, execute=unexpected) == rc.OK
    data = json.loads((tmp_path / "out/conformance.json").read_text())
    assert data["verdict"] == rc.GREEN and data["here"] == []
    with pytest.raises(ValueError):
        rc.load_import(tmp_path / "out/conformance.json")


def test_combined_gate_uses_each_sources_own_cell_and_preserves_its_diagnosis(tmp_path):
    args = ["--aggregate", "--out", str(tmp_path / "combined")]
    for plat in rc.PLATFORMS:
        matrix = _full()
        if plat == "macos":
            matrix["T17"][plat] = rc.Cell(
                rc.MISSING, "router suite unavailable", 1.25, ["missing target"]
            )
        if plat == "windows-rtx":
            del matrix["T13"][plat]
        # Each other report has a passing copy of both cells.
        report = tmp_path / f"{plat}.json"
        report.write_text(json.dumps(rc.to_json(matrix, [plat])), encoding="utf-8")
        args += ["--import", str(report)]

    def unexpected(*args):
        pytest.fail("combining reports started a local command")

    assert rc.main(args, execute=unexpected) == rc.OPEN
    output = tmp_path / "combined"
    data = json.loads((output / "conformance.json").read_text(encoding="utf-8"))
    cells = [cell for row in data["tests"].values() for cell in row["cells"].values()]
    assert len(cells) == 90
    assert sum(cell["status"] == rc.PASS for cell in cells) == 88
    assert data["verdict"] == "red"
    assert data["tests"]["T13"]["cells"]["windows-rtx"]["status"] == rc.SKIPPED
    assert data["tests"]["T17"]["cells"]["macos"] == {
        "status": rc.MISSING,
        "detail": "router suite unavailable",
        "seconds": 1.25,
        "tail": ["missing target"],
    }
    md = (output / "conformance.md").read_text(encoding="utf-8")
    assert "Verdict: **red**" in md
    assert "T17 on macos: missing: router suite unavailable" in md
    assert "missing target" in md
