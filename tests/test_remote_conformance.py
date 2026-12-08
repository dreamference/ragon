"""The conformance runner (specs/DREAMFERENCE_RAGON_REMOTE_SESSIONS.md §10 and §14.4, row RS12).

Stand-in executors only: nothing here starts the commands of the manifest, a node or the network.
"""

import json
import re
import sys
from pathlib import Path

import pytest

sys.path.insert(0, str(Path(__file__).resolve().parent.parent / "scripts"))
import remote_conformance as rc

SPEC = Path(__file__).resolve().parent.parent / "specs" / "DREAMFERENCE_RAGON_REMOTE_SESSIONS.md"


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


def test_a_failing_command_is_a_fail_with_its_tail_and_runs_once_per_t():
    calls = []

    def bad(argv, cwd, timeout):
        calls.append(argv)
        return _bad(argv, cwd, timeout)

    m = rc.run_matrix(("dgx-spark", "linux-amd"), only=("T13",), execute=bad)
    assert m["T13"]["dgx-spark"].status == m["T13"]["linux-amd"].status == "fail"
    assert m["T13"]["linux-amd"].tail[-1] == "1 failed"
    assert len(calls) == 1
    assert rc.verdict(m) == "red"


def test_a_node_needing_test_is_skipped_never_green():
    m = rc.run_matrix(("linux-amd",), only=("T14",), execute=_ok)
    assert m["T14"]["linux-amd"].status == "skipped"
    assert "node set" in m["T14"]["linux-amd"].detail
    assert rc.verdict(m) == "incomplete"


def test_verdict_green_needs_every_cell_to_pass():
    cell = rc.Cell
    assert rc.verdict({"T1": {"a": cell("pass"), "b": cell("pass")}}) == "green"
    assert rc.verdict({"T1": {"a": cell("pass"), "b": cell("skipped")}}) == "incomplete"
    assert rc.verdict({"T1": {"a": cell("skipped"), "b": cell("missing")}}) == "red"


def test_the_manifest_files_that_exist_are_real_pytest_targets():
    root = Path(__file__).resolve().parent.parent
    for t, spec in rc.MANIFEST.items():
        if spec.argv:
            assert spec.files, t
            assert all((root / f).exists() for f in spec.files), t
            assert all(a in spec.argv for a in spec.files), t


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


def test_main_exit_zero_only_when_green(monkeypatch, tmp_path):
    monkeypatch.setattr(
        rc, "MANIFEST", {t: rc.Spec("x", "RS0", argv=("{python}",)) for t in rc.TESTS}
    )
    assert rc.main(["--here", ",".join(rc.PLATFORMS)], execute=_ok) == rc.OK


@pytest.mark.parametrize("flag", [["--here", "amiga"], ["--only", "T19"]])
def test_unknown_names_are_refused(flag):
    assert rc.main(flag, execute=_ok) == rc.ERROR
