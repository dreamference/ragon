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
    result = subprocess.run(
        [sys.executable, "-c", chat_job()["steps"][-1]["run"]],
        cwd=tmp_path,
        capture_output=True,
        text=True,
    )
    if missing is None and future_status == "run":
        assert result.returncode == 0, result.stderr
    else:
        assert result.returncode != 0
        if missing:
            assert missing in result.stderr
        if future_status != "run":
            assert "tiny_future" in result.stderr
