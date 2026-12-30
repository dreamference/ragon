"""The hosted engine gate runs every host test of an engine and refuses a test nobody classified."""

import json
import os
import re
import subprocess
import sys
from pathlib import Path

import pytest

from scripts import engine_ctest_classes as classes

SCRIPT = Path(classes.__file__)
GATE = SCRIPT.with_name("engine_host_ctest.sh")
# Stands in for the downloads and build tools of the gate; CTest reports what FIXTURE holds.
TOOL = """#!/bin/bash
case "$(basename "$0") $*" in
  "sha256sum "*) cat > /dev/null ;; # the gate pipes into it: unread input ends the gate with 141
  "ctest "*--show-only*) cat "$FIXTURE/registered.json" ;;
  "ctest "*)
    while [[ $1 != -R ]]; do shift; done
    echo "$2" > "$FIXTURE/ran"
    while [[ $1 != --output-junit ]]; do shift; done
    cp "$FIXTURE/report.xml" "$2" ;;
  "cmake -S "*)
    # As CMake without proxygen: only the built-in HTTP front gives a server, and with it the server's port test.
    [[ " $* " == *" -DRAGON_SERVE_MINI_HTTP=ON "* ]] ||
      sed -i 's/{"name": "serve_ports"}, //' "$FIXTURE/registered.json"
    mkdir -p "$FIXTURE/out/build"; : > "$FIXTURE/out/build/CTestTestfile.cmake" ;;
esac
"""


def engine_with(tmp_path: Path, listing: str | None) -> Path:
    """An engine checkout, with or without its own tests/ctest_classes.txt."""
    engine = tmp_path / "engine"
    (engine / "tests").mkdir(parents=True)
    if listing is not None:
        (engine / "tests/ctest_classes.txt").write_text(listing, encoding="utf-8")
    git = [
        "git",
        "-C",
        str(engine),
        "-c",
        "user.name=fixture",
        "-c",
        "user.email=f@example.invalid",
    ]
    subprocess.run([*git, "init", "-q"], check=True)
    subprocess.run([*git, "commit", "-q", "--allow-empty", "-m", "fixture"], check=True)
    return engine


def inventory(tmp_path: Path, *names: str) -> Path:
    """CTest's own listing of the registered tests."""
    path = tmp_path / "registered.json"
    path.write_text(json.dumps({"tests": [{"name": name} for name in names]}), encoding="utf-8")
    return path


def verify(engine: Path, registered: Path, report: str) -> subprocess.CompletedProcess[str]:
    results = registered.with_name("results.xml")
    results.write_text(f"<testsuite>{report}</testsuite>", encoding="utf-8")
    command = [sys.executable, str(SCRIPT), "verify", str(engine), str(registered), str(results)]
    return subprocess.run(command, capture_output=True, text=True, check=False)


def test_a_host_test_must_have_run(tmp_path: Path) -> None:
    engine = engine_with(tmp_path, "# note\nhost api\nhost link\ngpu kernels\nmodel validate\n")
    registered = inventory(tmp_path, "api", "link", "kernels", "validate")
    ran = '<testcase name="api" status="run"/><testcase name="link" status="run"/>'
    assert verify(engine, registered, ran).returncode == 0
    for report in (
        '<testcase name="api" status="run"/>',
        '<testcase name="api" status="run"/><testcase name="link" status="run"><skipped/></testcase>',
        '<testcase name="api" status="run"/><testcase name="link" status="fail"/>',
    ):
        result = verify(engine, registered, report)
        assert result.returncode != 0
        assert "Host tests missing or skipped: link" in result.stderr


def test_an_unclassified_test_is_refused_by_name(tmp_path: Path) -> None:
    engine = engine_with(tmp_path, "host api\n")
    with pytest.raises(SystemExit, match=r"Unclassified CTests .*: advisor_new, glm53_new"):
        classes.host_tests(engine, inventory(tmp_path, "api", "glm53_new", "advisor_new"))


def test_a_test_of_another_backend_is_not_expected_here(tmp_path: Path) -> None:
    engine = engine_with(tmp_path, "host api\nhost metal_plan metal\ngpu prefill_hip hip\n")
    assert classes.host_tests(engine, inventory(tmp_path, "api")) == ["api"]
    with pytest.raises(SystemExit, match=r"Unclassified CTests .*: metal_plan"):
        classes.host_tests(engine, inventory(tmp_path, "api", "metal_plan"))


@pytest.mark.parametrize(
    "line", ["gpu link", "host link", "host link metal", "cpu new", "host", "host new hip x"]
)
def test_a_second_class_or_a_malformed_line_is_refused(tmp_path: Path, line: str) -> None:
    engine = engine_with(tmp_path, f"host api\nhost link\n{line}\n")
    with pytest.raises(SystemExit, match=re.escape(repr(line))):
        classes.host_tests(engine, inventory(tmp_path, "api", "link"))


def test_a_listed_host_test_the_build_lost_is_refused(tmp_path: Path) -> None:
    engine = engine_with(tmp_path, "host api\nhost link\n")
    with pytest.raises(SystemExit, match="Host tests not registered: link"):
        classes.host_tests(engine, inventory(tmp_path, "api"))


def test_an_older_engine_takes_its_list_by_commit(
    tmp_path: Path, monkeypatch: pytest.MonkeyPatch
) -> None:
    engine = engine_with(tmp_path, None)
    monkeypatch.setattr(classes, "OLDER", tmp_path)
    registered = inventory(tmp_path, "api", "kernels")
    with pytest.raises(SystemExit, match="has no list of its CTest classes"):
        classes.host_tests(engine, registered)
    commit = subprocess.check_output(["git", "-C", str(engine), "rev-parse", "HEAD"], text=True)
    (tmp_path / f"{commit.strip()}.txt").write_text("host api\ngpu kernels\n", encoding="utf-8")
    assert classes.host_tests(engine, registered) == ["api"]


def test_build_targets_come_from_the_registered_commands(tmp_path: Path) -> None:
    (tmp_path / "CTestTestfile.cmake").write_text(
        f'add_test([=[advisor_pair]=] "{tmp_path}/ragon-pair-tests")\n'
        f'set_tests_properties([=[advisor_pair]=] PROPERTIES  LABELS "check")\n'
        f'add_test([=[glm53_fixtures]=] "/usr/bin/python3" "/src/fixtures.py" "{tmp_path}/glm53_fixtures")\n'
        f'add_test(cli "/usr/bin/python3" "/src/cli.py" "{tmp_path}/ragon-cli" "{tmp_path}/ragon-win")\n'
        f'add_test([=[kernels]=] "{tmp_path}/ragon-kernel-tests")\n',
        encoding="utf-8",
    )
    targets = {"ragon-pair-tests", "ragon-cli", "ragon-win", "ragon-kernel-tests"}
    host = ["advisor_pair", "cli", "glm53_fixtures"]
    assert classes.programs(tmp_path, host, targets) == [
        "ragon-cli",
        "ragon-pair-tests",
        "ragon-win",
    ]


def test_the_test_of_all_check_programs_gets_them_built(tmp_path: Path) -> None:
    (tmp_path / "CTestTestfile.cmake").write_text(
        f'add_test(api "{tmp_path}/ragon-api-tests")\n'
        f'add_test(check_programs "/usr/bin/python3" "/src/check_programs.py" "{tmp_path}")\n',
        encoding="utf-8",
    )
    targets = {"all", "check", "ragon-api-tests", "ragon-kernel-tests"}
    built = classes.programs(tmp_path, ["api", "check_programs"], targets)
    assert built == ["all", "ragon-api-tests"]  # `check` would run the GPU tests
    assert classes.programs(tmp_path, ["api"], targets) == ["ragon-api-tests"]


def run_gate(tmp_path: Path, engine: Path, report: str) -> subprocess.CompletedProcess[str]:
    """The gate's own script, with TOOL in place of the downloads and build tools."""
    (engine / "scripts").mkdir()
    (engine / "scripts/build_xgrammar.sh").touch()
    (tmp_path / "report.xml").write_text(f"<testsuite>{report}</testsuite>", encoding="utf-8")
    tools = tmp_path / "bin"
    tools.mkdir()
    for name in ("cmake", "ctest", "curl", "ninja", "sha256sum"):
        (tools / name).write_text(TOOL, encoding="utf-8")
        (tools / name).chmod(0o755)
    env = {**os.environ, "PATH": f"{tools}:{os.environ['PATH']}", "FIXTURE": str(tmp_path)}
    command = ["bash", str(GATE), str(engine), str(tmp_path / "out")]
    return subprocess.run(command, env=env, capture_output=True, text=True, check=False)


needs_linux = pytest.mark.skipif(
    sys.platform != "linux",
    reason="the gate builds the engine with CUDA on Linux; it uses GNU realpath and bash 4",
)


@needs_linux
def test_the_gate_builds_the_server_without_proxygen(tmp_path: Path) -> None:
    engine = engine_with(tmp_path, "host api\nhost serve_ports\n")
    inventory(tmp_path, "serve_ports", "api")
    ran = '<testcase name="api" status="run"/><testcase name="serve_ports" status="run"/>'
    result = run_gate(tmp_path, engine, ran)
    assert result.returncode == 0, result.stderr
    assert (tmp_path / "ran").read_text() == "^(api|serve_ports)$\n"


@needs_linux
@pytest.mark.parametrize(
    ("listing", "status", "error"),
    [
        ("host advisor_new\nhost api\ngpu kernels\n", "run", None),
        ("host api\ngpu kernels\n", "run", "Unclassified CTests .*: advisor_new"),
        ("host advisor_new\nhost api\ngpu kernels\n", "notrun", "missing or skipped: advisor_new"),
    ],
)
def test_the_gate_runs_the_engines_host_class_and_nothing_unclassified(
    tmp_path: Path, listing: str, status: str, error: str | None
) -> None:
    engine = engine_with(tmp_path, listing)
    inventory(tmp_path, "advisor_new", "api", "kernels")
    ran = f'<testcase name="advisor_new" status="{status}"/><testcase name="api" status="run"/>'
    result = run_gate(tmp_path, engine, ran)
    if error is None:
        assert result.returncode == 0, result.stderr
        assert (tmp_path / "ran").read_text() == "^(advisor_new|api)$\n"
    else:
        assert result.returncode != 0
        assert re.search(error, result.stderr)
