"""Keep the trusted runner building the pinned server and executing its CTest contracts."""

import subprocess
import sys
import xml.etree.ElementTree as ET
from pathlib import Path

import pytest
import yaml

WORKFLOW = Path(__file__).resolve().parents[1] / ".github/workflows/engine-chat.yml"
BUILD = "${{ runner.temp }}/tiny-build"
CONTRACTS = (
    "tiny_chat",
    "tiny_structured",
    "tiny_context_limit",
    "tiny_sessions",
    "tiny_memory_gate",
)


def chat_job() -> dict:
    return yaml.safe_load(WORKFLOW.read_text(encoding="utf-8"))["jobs"]["engine-chat"]


def test_trusted_triggers_cover_release_lines_and_engine_pin() -> None:
    workflow = yaml.safe_load(WORKFLOW.read_text(encoding="utf-8"))
    events = workflow[True]  # PyYAML reads the unquoted "on" key as True.
    assert set(events) == {"push", "workflow_dispatch"}
    assert set(events["push"]) == {"branches", "paths"}
    assert set(events["push"]["branches"]) == {"main", "next/**"}
    assert set(events["push"]["paths"]) == {
        "ragon-engine",
        ".gitmodules",
        ".github/workflows/engine-chat.yml",
    }
    assert workflow["concurrency"]["group"] == "pinned-server-chat-${{ github.ref }}"


def test_pinned_server_build_and_ctest_are_required() -> None:
    job = chat_job()
    assert job["runs-on"] == ["self-hosted", "linux", "ARM64", "gb10"]
    assert all(
        "if" not in part and "continue-on-error" not in part for part in [job, *job["steps"]]
    )
    checkout, engine, grammar, server, suite, results = job["steps"]
    assert checkout["uses"].startswith("actions/checkout@")
    assert engine["run"] == "git submodule update --init --depth 1 ragon-engine"
    install, archive = grammar["run"].splitlines()
    assert install.endswith(' ragon-engine/scripts/build_xgrammar.sh "$RUNNER_TEMP/xgrammar"')
    assert archive == 'test -s "$RUNNER_TEMP/xgrammar/lib/libxgrammar.a"'
    configure, build = server["run"].splitlines()
    assert configure == (
        'cmake -S ragon-engine -B "$RUNNER_TEMP/tiny-build" -DRAGON_SERVE_MINI_HTTP=ON '
        '-DRAGON_GRAMMAR=ON -DRAGON_XGRAMMAR_PREFIX="$RUNNER_TEMP/xgrammar"'
    )
    assert build == 'cmake --build "$RUNNER_TEMP/tiny-build" --target ragon-serve --parallel 6'
    assert suite["working-directory"] == results["working-directory"] == BUILD
    assert suite["run"].splitlines() == [
        "test -x ./ragon-serve",
        "ctest --no-tests=error --output-on-failure -R '^tiny_' --output-junit tiny-results.xml",
    ]
    assert results["shell"] == "python3 {0}"


def run_results_step(tmp_path: Path) -> subprocess.CompletedProcess[str]:
    return subprocess.run(
        [sys.executable, "-c", chat_job()["steps"][-1]["run"]],
        cwd=tmp_path,
        capture_output=True,
        text=True,
    )


@pytest.mark.parametrize(
    ("missing", "future_status"),
    [(name, "run") for name in CONTRACTS]
    + [(None, status) for status in ("run", "notrun", "disabled")],
)
def test_real_server_results_require_all_contracts(
    tmp_path: Path, missing: str | None, future_status: str
) -> None:
    suite = ET.Element("testsuite")
    for name in CONTRACTS:
        if name != missing:
            ET.SubElement(suite, "testcase", name=name, status="run")
    case = ET.SubElement(suite, "testcase", name="tiny_future", status=future_status)
    if future_status == "notrun":
        ET.SubElement(case, "skipped")
    ET.ElementTree(suite).write(tmp_path / "tiny-results.xml")
    result = run_results_step(tmp_path)
    if missing is None and future_status == "run":
        assert result.returncode == 0, result.stderr
    else:
        assert result.returncode != 0
        if missing:
            assert missing in result.stderr
        if future_status != "run":
            assert "tiny_future" in result.stderr


def test_pytest_skips_in_passing_ctest_report(tmp_path: Path) -> None:
    # Captured CTest report, retaining the statuses and pytest output used by the gate.
    report = """<testsuite tests="5" failures="0" skipped="0">
  <testcase name="tiny_chat" status="run">
    <system-out>ssss                                                                     [100%]
4 skipped in 0.01s
</system-out></testcase>
  <testcase name="tiny_structured" status="run">
    <system-out>sssssss                                                                  [100%]
7 skipped in 0.01s
</system-out></testcase>
  <testcase name="tiny_context_limit" status="run">
    <system-out>sss                                                                      [100%]
3 skipped in 0.01s
</system-out></testcase>
  <testcase name="tiny_sessions" status="run">
    <system-out>s                                                                        [100%]
1 skipped in 0.01s
</system-out></testcase>
  <testcase name="tiny_memory_gate" status="run">
    <system-out>ss                                                                       [100%]
2 skipped in 0.01s
</system-out></testcase>
</testsuite>"""
    (tmp_path / "tiny-results.xml").write_text(report, encoding="utf-8")
    result = run_results_step(tmp_path)
    assert result.returncode != 0
    assert all(name in result.stderr for name in CONTRACTS)


@pytest.mark.parametrize(
    ("summary", "skipped"),
    [("2 passed in 0.01s", False), ("1 passed, 1 skipped, 2 warnings in 0.01s", True)],
)
def test_pytest_summary_in_future_contract(tmp_path: Path, summary: str, skipped: bool) -> None:
    suite = ET.Element("testsuite")
    for name in (*CONTRACTS, "tiny_future"):
        case = ET.SubElement(suite, "testcase", name=name, status="run")
        ET.SubElement(case, "system-out").text = (
            summary if name == "tiny_future" else "1 passed in 0.01s"
        )
    ET.ElementTree(suite).write(tmp_path / "tiny-results.xml")
    result = run_results_step(tmp_path)
    if skipped:
        assert result.returncode != 0
        assert "tiny_future" in result.stderr
    else:
        assert result.returncode == 0, result.stderr
