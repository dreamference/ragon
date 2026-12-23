"""The pinned engine's real-server contracts: hosted jobs only, and no GPU run that is missing may look passed."""

import hashlib
import json
import shutil
import socket
import subprocess
import sys
import xml.etree.ElementTree as ET
from collections.abc import Callable
from pathlib import Path

import pytest
import yaml

from scripts import engine_hand_run as hand_run

ROOT = Path(__file__).resolve().parents[1]
WORKFLOW = ROOT / ".github/workflows/engine-chat.yml"
SCRIPT = ROOT / "scripts/engine_hand_run.py"
BUILD = ROOT / "scripts/engine_server_build.sh"
CONTRACTS = (
    "tiny_chat",
    "tiny_chat_fields",
    "tiny_context_limit",
    "tiny_drafter",
    "tiny_kv_pool",
    "tiny_memory_gate",
    "tiny_request_span",
    "tiny_sessions",
    "tiny_structured",
    "tiny_tokenizer",
)
OTHER = "b" * 40


def workflow() -> dict:
    return yaml.safe_load(WORKFLOW.read_text(encoding="utf-8"))


def test_triggers_cover_release_lines_the_engine_pin_and_a_manual_start() -> None:
    events = workflow()[True]  # PyYAML reads the unquoted "on" key as True.
    assert set(events) == {"push", "pull_request", "workflow_dispatch"}
    assert set(events["push"]) == {"branches", "paths"}
    assert set(events["push"]["branches"]) == {"main", "next/**"}
    assert set(events["pull_request"]) == {"paths"}
    assert events["pull_request"]["paths"] == events["push"]["paths"]
    assert set(events["push"]["paths"]) == {
        "ragon-engine",
        ".gitmodules",
        ".github/engine-hand-runs/**",
        ".github/workflows/engine-chat.yml",
        "scripts/engine_hand_run.py",
        "scripts/engine_server_build.sh",
    }
    inputs = events["workflow_dispatch"]["inputs"]
    assert set(inputs) == {"engine_commit", "results_sha256"}
    assert all(item["required"] and "default" not in item for item in inputs.values())


def test_no_job_waits_for_our_runner_or_can_be_skipped() -> None:
    jobs = workflow()["jobs"]
    assert set(jobs) == {"server-build", "gpu-hand-run"}
    for job in jobs.values():
        assert job["runs-on"] == "ubuntu-24.04"
        assert "needs" not in job
        for part in [job, *job["steps"]]:
            assert "if" not in part and "continue-on-error" not in part


def test_hosted_job_builds_the_server_and_compares_the_contracts() -> None:
    steps = workflow()["jobs"]["server-build"]["steps"]
    checkout, engine, _dependencies, server, contracts = steps
    assert checkout["uses"].startswith("actions/checkout@")
    assert engine["run"] == "git submodule update --init --depth 1 ragon-engine"
    assert server["run"] == 'bash scripts/engine_server_build.sh ragon-engine "$RUNNER_TEMP/engine"'
    assert contracts["run"] == (
        'python3 scripts/engine_hand_run.py list "$RUNNER_TEMP/engine/registered.json"'
    )
    build = BUILD.read_text(encoding="utf-8")
    assert "set -euo pipefail" in build
    assert "-DRAGON_SERVE_MINI_HTTP=ON -DRAGON_GRAMMAR=ON" in build
    assert "--target ragon-serve ragon-tokenize ragon-template" in build


@pytest.mark.parametrize("change", [None, "new", "twice", *CONTRACTS])
def test_required_set_must_equal_the_engines_own_list(tmp_path: Path, change: str | None) -> None:
    more = {"new": ["tiny_new"], "twice": ["tiny_chat"]}.get(change or "", [])
    names = [name for name in (*CONTRACTS, "api") if name != change] + more
    registered = tmp_path / "registered.json"
    registered.write_text(json.dumps({"tests": [{"name": name} for name in names]}))
    result = subprocess.run(
        [sys.executable, str(SCRIPT), "list", str(registered)],
        capture_output=True,
        text=True,
        check=False,
    )
    if change is None:
        assert result.returncode == 0, result.stdout
    else:
        assert result.returncode == 1
        assert (more[0] if more else str(change)) in result.stdout


def report(outputs: dict[str, str | None], status: dict[str, str] | None = None) -> bytes:
    """A CTest JUnit report."""
    suite = ET.Element("testsuite")
    for name, output in outputs.items():
        state = (status or {}).get(name, "run")
        case = ET.SubElement(suite, "testcase", name=name, classname=name, status=state)
        if state == "notrun":  # "disabled" stands alone, so the status itself has to be read
            ET.SubElement(case, "skipped")
        if output is not None:
            ET.SubElement(case, "system-out").text = output
    return ET.tostring(suite)


def git(folder: Path, *command: str) -> str:
    identity = ["-c", "user.name=fixture", "-c", "user.email=fixture@example.invalid"]
    return subprocess.check_output(
        ["git", "-C", str(folder), *identity, *command], text=True
    ).strip()


def engine_with(folder: Path, contract: str) -> str:
    """An engine checkout whose contracts all hold `contract`, at the commit returned."""
    (folder / "tests/server").mkdir(parents=True)
    for name in CONTRACTS:
        (folder / f"tests/server/{name}.py").write_text(contract)
    # As in the engine: pytest then names a contract's file from this folder, not from the engine's root.
    (folder / "tests/server/pytest.ini").write_text("[pytest]\npython_files = test_*.py\n")
    git(folder, "init", "-q")
    git(folder, "add", ".")
    git(folder, "commit", "-qm", "fixture")
    return git(folder, "rev-parse", "HEAD")


FOUR_CASES = (
    "import pytest\n\n@pytest.mark.parametrize('n', range(3))\ndef test_reply(n):\n    pass\n\n"
    "def test_stream():\n    pass\n"
)
CASES = ["test_reply[0]", "test_reply[1]", "test_reply[2]", "test_stream"]


def printed(name: str, cases: list[str] = CASES, closing: str = "4 passed in 0.01s") -> str:
    """What `pytest -q -rap` prints for a contract, its file named from the engine's root."""
    lines = [f"PASSED tests/server/{name}.py::{case}" for case in cases]
    return "\n".join(["....  [100%]", "=== short test summary info ===", *lines, closing, ""])


PASSES: dict[str, str | None] = {name: printed(name) for name in CONTRACTS}


class HandRun:
    """A product commit that pins an engine, with one recorded hand run."""

    def __init__(self, root: Path, engine: Path) -> None:
        self.root = root
        (root / "scripts").mkdir(parents=True)
        shutil.copy(SCRIPT, root / "scripts")
        shutil.copytree(engine, root / "ragon-engine")
        self.pin = git(engine, "rev-parse", "HEAD")
        git(root, "init", "-q")
        git(root, "update-index", "--add", "--cacheinfo", f"160000,{self.pin},ragon-engine")
        git(root, "commit", "-qm", "fixture")
        self.folder = root / ".github/engine-hand-runs" / self.pin
        self.folder.mkdir(parents=True)

    def write(self, results: bytes, **changes: object) -> None:
        """Record these results, with a true checksum unless a change says otherwise; None leaves a field out."""
        self.sha256 = hashlib.sha256(results).hexdigest()
        record = {
            "engine_commit": self.pin,
            "tests": list(CONTRACTS),
            "results_sha256": self.sha256,
            "ctest_exit": 0,
        } | changes
        (self.folder / "results.xml").write_bytes(results)
        (self.folder / "record.json").write_text(
            json.dumps({name: value for name, value in record.items() if value is not None})
        )

    def gate(self, event: str = "push", commit: str = "", sha256: str = "") -> str | None:
        """Run the workflow's own step; None when it passes, else its output."""
        step = workflow()["jobs"]["gpu-hand-run"]["steps"][-1]
        assert step["env"] == {
            "HAND_RUN_COMMIT": "${{ inputs.engine_commit }}",
            "HAND_RUN_SHA256": "${{ inputs.results_sha256 }}",
        }
        assert "${{" not in step["run"]
        result = subprocess.run(
            ["bash", "-eo", "pipefail", "-c", step["run"]],
            cwd=self.root,
            env={
                "PATH": f"{Path(sys.executable).parent}:/usr/bin:/bin",
                "GITHUB_EVENT_NAME": event,
                "HAND_RUN_COMMIT": commit,
                "HAND_RUN_SHA256": sha256,
            },
            capture_output=True,
            text=True,
            check=False,
        )
        return None if result.returncode == 0 else result.stdout + result.stderr


@pytest.fixture
def recorded(tmp_path: Path) -> HandRun:
    engine_with(tmp_path / "engine", FOUR_CASES)
    run = HandRun(tmp_path / "product", tmp_path / "engine")
    run.write(report(PASSES))
    return run


def test_complete_record_passes_on_every_event(recorded: HandRun) -> None:
    assert recorded.gate("push") is None
    assert recorded.gate("pull_request") is None
    assert recorded.gate("workflow_dispatch", recorded.pin, recorded.sha256) is None


@pytest.mark.parametrize(
    ("commit", "sha256", "error"),
    [
        (OTHER, None, "stale"),
        ("", None, "stale"),
        ("short", None, "stale"),
        ("pin", "0" * 64, "the manual start names"),
        ("pin", "", "the manual start names"),
        ("pin", "$(touch injected)", "the manual start names"),
    ],
)
def test_manual_start_must_name_this_pins_run(
    recorded: HandRun, commit: str, sha256: str | None, error: str
) -> None:
    given = recorded.sha256 if sha256 is None else sha256
    commit = {"pin": recorded.pin, "short": recorded.pin[:12]}.get(commit, commit)
    output = recorded.gate("workflow_dispatch", commit, given)
    assert output and "::error::" in output and error in output
    assert not (recorded.root / "injected").exists()


BROKEN: dict[str, tuple[Callable[[HandRun], object], str]] = {
    "no record": (lambda run: shutil.rmtree(run.folder), "no hand run on a GB10 is recorded"),
    "no results": (lambda run: (run.folder / "results.xml").unlink(), "results.xml is missing"),
    "no record.json": (lambda run: (run.folder / "record.json").unlink(), "record.json is missing"),
    "not JSON": (lambda run: (run.folder / "record.json").write_text("{"), "cannot be read"),
    "no commit": (lambda run: (run.folder / "record.json").write_text("{}"), "cannot be read"),
    "not XML": (lambda run: run.write(b"<testsuite>"), "cannot be read"),
    "stale": (
        lambda run: run.write(report(PASSES), engine_commit=OTHER),
        f"stale: the record is of engine {OTHER}",
    ),
    "edited results": (
        lambda run: run.write(report(PASSES), results_sha256="0" * 64),
        "the record says",
    ),
    "empty results": (lambda run: run.write(b"<testsuite/>"), "missing in the results: tiny_chat"),
    "partial list": (
        lambda run: run.write(report(PASSES), tests=CONTRACTS[1:]),
        "missing in the record's test list: tiny_chat",
    ),
    "a contract listed twice": (
        lambda run: run.write(report(PASSES), tests=[*CONTRACTS, "tiny_chat"]),
        "more than once in the record's test list: tiny_chat",
    ),
    "no exit": (
        lambda run: run.write(report(PASSES), ctest_exit=None),
        "cannot be read: KeyError('ctest_exit')",
    ),
    "exit 8": (
        lambda run: run.write(report(PASSES), ctest_exit=8),
        "CTest's exit was 8, not 0",
    ),
    "exit false": (
        lambda run: run.write(report(PASSES), ctest_exit=False),
        "CTest's exit was False, not 0",
    ),
    "edited engine": (
        lambda run: (run.root / "ragon-engine/tests/server/tiny_chat.py").write_text("edited"),
        "is not a clean checkout",
    ),
    "unknown contract": (
        lambda run: run.write(report(PASSES | {"tiny_new": printed("tiny_new")})),
        "in the results but not required",
    ),
}


@pytest.mark.parametrize("name", BROKEN)
def test_broken_record_is_refused(recorded: HandRun, name: str) -> None:
    damage, error = BROKEN[name]
    damage(recorded)
    output = recorded.gate()
    assert output and error in output, output
    assert "Traceback" not in output


def edited(change: Callable[[ET.Element], object]) -> bytes:
    """A report that would pass, after `change` to its suite."""
    suite = ET.fromstring(report(PASSES))
    change(suite)
    return ET.tostring(suite)


def nest(suite: ET.Element, results: bytes) -> None:
    """Put a second suite inside the first."""
    suite.append(ET.fromstring(results))


FAILED_AGAIN = report({"tiny_chat": "1 failed in 0.01s"}, {"tiny_chat": "fail"})
UNTRUE: dict[str, tuple[bytes, str]] = {
    "a row twice": (
        edited(lambda suite: suite.append(suite[0])),
        "more than once in the results: tiny_chat\n",
    ),
    "a row twice, one of them failed": (
        edited(lambda suite: suite.append(ET.fromstring(FAILED_AGAIN)[0])),
        "more than once in the results: tiny_chat\n",
    ),
    "a row without a name": (
        edited(lambda suite: ET.SubElement(suite, "testcase", status="run")),
        "in the results but not required",
    ),
    "a name with a space": (
        edited(lambda suite: suite[0].set("name", "tiny_chat ")),
        "missing in the results: tiny_chat\n",
    ),
    "another class": (
        edited(lambda suite: suite[0].set("classname", "tiny_sessions")),
        "tiny_chat: its classname is 'tiny_sessions'",
    ),
    "a suite in the suite": (
        edited(lambda suite: nest(suite, FAILED_AGAIN)),
        "not a CTest report: testsuite in testsuite",
    ),
    "two suites in one": (
        b"<testsuites>" + report(PASSES) + FAILED_AGAIN + b"</testsuites>",
        "not a CTest report: it starts with testsuites",
    ),
    "another root with the rows": (
        report(PASSES).replace(b"testsuite>", b"results>"),
        "not a CTest report: it starts with results",
    ),
    "two suites side by side": (report(PASSES) + FAILED_AGAIN, "results.xml cannot be read"),
    "a row in a row": (
        edited(lambda suite: suite[0].append(ET.fromstring(FAILED_AGAIN)[0])),
        "not a CTest report: testcase in testcase",
    ),
    "a row of another namespace": (
        edited(lambda suite: ET.SubElement(suite, "{urn:x}testcase", name="tiny_chat")),
        "not a CTest report: {urn:x}testcase in testsuite",
    ),
    "an error": (
        edited(lambda suite: ET.SubElement(suite[0], "error")),
        "not a CTest report: error in testcase",
    ),
    "a second output": (
        edited(lambda suite: setattr(ET.SubElement(suite[0], "system-out"), "text", "1 failed")),
        "tiny_chat: 2 outputs",
    ),
    "output behind an element": (
        edited(lambda suite: setattr(ET.SubElement(suite[0][0], "b"), "tail", "1 failed in 1s")),
        "not a CTest report: b in system-out",
    ),
    "the name only in a property": (
        edited(
            lambda suite: (
                suite.remove(suite[0]),
                ET.SubElement(
                    ET.SubElement(suite[0], "properties"), "property", name="tiny_chat", value="run"
                ),
            )
        ),
        "missing in the results: tiny_chat\n",
    ),
}


@pytest.mark.parametrize("name", UNTRUE)
def test_a_report_that_only_looks_complete_is_refused(recorded: HandRun, name: str) -> None:
    results, error = UNTRUE[name]
    recorded.write(results)
    output = recorded.gate()
    assert output and error in output, output
    assert "Traceback" not in output


def test_labels_of_a_test_are_no_fault(recorded: HandRun) -> None:
    def label(suite: ET.Element) -> None:
        for case in suite:
            labels = ET.SubElement(case, "properties")
            ET.SubElement(labels, "property", name="cmake_labels", value="validate")

    recorded.write(edited(label))
    assert recorded.gate() is None


def test_the_rows_are_compared_before_the_cases(recorded: HandRun) -> None:
    recorded.write(report(dict.fromkeys(CONTRACTS[1:], "4 passed in 0.01s")))
    output = recorded.gate()
    assert output and output.splitlines() == ["::error::missing in the results: tiny_chat"]


@pytest.mark.parametrize("missing", CONTRACTS)
def test_every_contract_must_be_in_the_results(recorded: HandRun, missing: str) -> None:
    recorded.write(report({name: PASSES[name] for name in CONTRACTS if name != missing}))
    output = recorded.gate()
    assert output and f"missing in the results: {missing}\n" in output


@pytest.mark.parametrize("status", ["fail", "notrun", "disabled"])
def test_ctest_status_other_than_run_is_refused(recorded: HandRun, status: str) -> None:
    recorded.write(report(PASSES, {"tiny_drafter": status}))
    output = recorded.gate()
    assert output and "tiny_drafter: " in output


@pytest.mark.parametrize(
    ("closing", "error"),
    [
        ("=== 4 passed, 1 warning in 61.00s (0:01:01) ===", None),
        ("4 passed, 3 subtests passed in 0.01s", None),
        ("1 passed, 1 skipped, 2 warnings in 0.01s", "pytest reports 1 skipped"),
        ("1 failed, 1 passed in 0.01s", "pytest reports 1 failed"),
        ("1 passed, 1 error in 0.01s", "pytest reports 1 error"),
        ("1 passed, 1 xfailed in 0.01s", "pytest reports 1 xfailed"),
        ("1 passed, 1 xpassed in 0.01s", "pytest reports 1 xpassed"),
        ("1 passed, 3 deselected in 0.01s", "pytest reports 3 deselected"),
        ("1 passed, 1 rerun in 0.01s", "pytest reports 1 rerun"),
        ("no tests ran in 0.01s", "missing pytest summary"),
        (None, "missing pytest summary"),
        ("starting pytest\n2 requests in total", "missing pytest summary"),
        (
            "1 passed in 0.01s\n[This part of the test output was removed since it exceeds the "
            "threshold of 1024 bytes.]",
            "truncated CTest output",
        ),
    ],
)
def test_pytest_must_close_with_passes_only(
    recorded: HandRun, closing: str | None, error: str | None
) -> None:
    tiny_chat = None if closing is None else printed("tiny_chat", closing=closing)
    recorded.write(report(PASSES | {"tiny_chat": tiny_chat}))
    result = recorded.gate()
    if error is None:
        assert result is None
    else:
        assert result and f"tiny_chat: {error}" in result


CHAT = "tests/server/tiny_chat.py::"


@pytest.mark.parametrize(
    ("ran", "error"),
    [
        (printed("tiny_chat", CASES[:3]), f"no pass of {CHAT}test_stream\n"),
        (printed("tiny_chat", []), f"no pass of {CHAT}test_reply[0], {CHAT}test_reply[1]"),
        (
            printed("tiny_chat", [*CASES[:3], "test_other"]),
            f"no pass of {CHAT}test_stream; passed, but not one of its cases: {CHAT}test_other\n",
        ),
        (
            printed("tiny_chat", [*CASES, "test_stream"]),
            f"passed, but not one of its cases: {CHAT}test_stream\n",
        ),
        (printed("tiny_sessions"), f"no pass of {CHAT}test_reply[0]"),
        ("....  [100%]\n4 passed in 0.01s\n", f"no pass of {CHAT}test_reply[0]"),
        (
            f"PASSED {CHAT}test_stream\n" + printed("tiny_chat", CASES[:3]),
            f"no pass of {CHAT}test_stream\n",
        ),
        (printed("tiny_sessions") + printed("tiny_chat"), "2 lists of outcomes\n"),
        (printed("tiny_chat", CASES[:3]) + printed("tiny_chat"), "2 lists of outcomes\n"),
        (
            printed("tiny_chat", CASES[:3]) + f"PASSED {CHAT}test_stream\n",
            f"no pass of {CHAT}test_stream\n",
        ),
        (
            printed("tiny_chat", closing="14 passed in 0.01s"),
            "pytest names 4 passed cases, but counts 14 passed\n",
        ),
    ],
    ids=[
        "fewer",
        "none",
        "another",
        "twice",
        "another file",
        "only a count",
        "printed by a test",
        "another file first",
        "a second list",
        "after the closing line",
        "another count",
    ],
)
def test_exactly_the_engines_cases_must_have_passed(
    recorded: HandRun, ran: str, error: str
) -> None:
    """The closing count is right every time but the last, so only the names tell."""
    recorded.write(report(PASSES | {"tiny_chat": ran}))
    result = recorded.gate()
    assert result and f"tiny_chat: {error}" in result


class Build:
    """A finished engine_server_build.sh whose contracts need no GPU; CTest and pytest are the real ones."""

    def __init__(self, root: Path, contract: str) -> None:
        self.engine, self.build, self.records = (
            root / name for name in ("engine", "build", "records")
        )
        self.commit = engine_with(self.engine, contract)
        (self.build / "server").mkdir(parents=True)
        (self.build / "server/ragon-serve").write_text("server")
        (self.build / "commit").write_text(self.commit)
        self.register()

    def register(self, names: tuple[str, ...] = CONTRACTS, options: str = "") -> None:
        python = Path(sys.executable).as_posix()
        (self.build / "server/CTestTestfile.cmake").write_text(
            "\n".join(
                # The engine registers its contracts through CMake's env, which starts Python as a child.
                f'add_test({name} "{shutil.which("cmake")}" -E env RAGON_SERVE_BIN=server '
                f'"{python}" -B -m pytest -q -s {options} -p no:cacheprovider '
                f'"{self.engine}/tests/server/{name}.py")'
                for name in names
            )
        )
        (self.build / "registered.json").write_text(
            json.dumps({"tests": [{"name": name} for name in names]})
        )

    def run(self) -> list[str]:
        return hand_run.run(self.engine, self.build, self.records)

    def gate(self) -> str | None:
        """The workflow's own check of what the last run left, whatever that run itself decided about it."""
        product = HandRun(self.build.parent / "product", self.engine)
        shutil.copytree(self.build / "attempt" / self.commit, product.folder, dirs_exist_ok=True)
        return product.gate()


# More than CTest's default limit of 1,024 bytes stands before pytest's closing summary, and a case is named like
# the title of pytest's list of outcomes.
CONTRACT = (
    "import os\nimport socket\nfrom pathlib import Path\nimport pytest\n\n"
    "@pytest.mark.parametrize('text', ['<a> \"b\" & c', 'short test summary info'])\n"
    "def test_reply(text):\n    pass\n\n"
    "def test_contract():\n    print('x' * 2048, Path.home(), socket.gethostname())\n"
)
needs_ctest = pytest.mark.skipif(shutil.which("ctest") is None, reason="CTest is not installed")


@needs_ctest
def test_a_complete_hand_run_becomes_the_record(
    tmp_path: Path, monkeypatch: pytest.MonkeyPatch
) -> None:
    built = Build(tmp_path, CONTRACT)
    monkeypatch.setenv("PYTEST_ADDOPTS", "-k reply")  # must not narrow the run
    monkeypatch.setenv("PYTEST_PLUGINS", "no_such_plugin")  # must not reach it either
    assert built.run() == []
    folder = built.records / built.commit
    record = json.loads((folder / "record.json").read_text())
    assert record["ctest_exit"] == 0
    results = (folder / "results.xml").read_text()
    for case in ET.fromstring(results).findall("testcase"):
        file = f"PASSED tests/server/{case.get('name')}.py::"
        lines = case.findtext("system-out", "").splitlines()
        assert [line for line in lines if line.startswith("PASSED")] == [
            f'{file}test_reply[<a> "b" & c]',
            f"{file}test_reply[short test summary info]",
            f"{file}test_contract",
        ]
    assert "x" * 2048 in results
    assert str(Path.home()) not in results and socket.gethostname() not in results
    assert built.gate() is None
    # A proven record is never replaced by another run.
    assert "exists already" in built.run()[0]
    assert (folder / "results.xml").read_text() == results


@needs_ctest
@pytest.mark.parametrize(
    ("line", "error"),
    [
        ("    pytest.skip('case')\n", "tiny_chat: pytest reports 1 skipped"),
        ("    assert False\n", "tiny_chat: failed"),
    ],
)
def test_a_failed_hand_run_writes_no_record_and_can_be_repeated(
    tmp_path: Path, line: str, error: str
) -> None:
    built = Build(tmp_path, CONTRACT + "    if not os.environ.get('FIXED'):\n    " + line)
    for _ in range(2):
        assert error in built.run()
        assert not built.records.exists()
    with pytest.MonkeyPatch.context() as patch:
        patch.setenv("FIXED", "1")
        assert built.run() == []
    assert (built.records / built.commit / "record.json").is_file()


@needs_ctest
def test_a_hand_run_of_half_the_cases_is_refused(tmp_path: Path) -> None:
    """Narrower discovery reports neither a skip nor a deselection."""
    built = Build(tmp_path, CONTRACT)
    built.register(options="-o python_functions=test_reply")
    problems = built.run()
    assert problems[:-1] == [
        f"{name}: no pass of tests/server/{name}.py::test_contract" for name in CONTRACTS
    ]
    assert not built.records.exists()


@needs_ctest
@pytest.mark.parametrize("entry", ["run", "check"])
@pytest.mark.parametrize(
    "other", ["tiny_sessions", "same name elsewhere", "another engine", "the build"]
)
def test_a_contract_that_ran_another_file_is_refused(
    tmp_path: Path, entry: str, other: str
) -> None:
    """The other file has as many cases with the same names, so only the file tells them apart."""
    built = Build(tmp_path, CONTRACT)
    file = {
        "tiny_sessions": built.engine / "tests/server/tiny_sessions.py",
        "same name elsewhere": built.engine / "tests/other/tiny_kv_pool.py",
        "another engine": tmp_path / "other/tests/server/tiny_kv_pool.py",
        # CTest runs here, so pytest prints this file just as the engine's own is named from the engine's root.
        "the build": built.build / "server/tests/server/tiny_kv_pool.py",
    }[other]
    file.parent.mkdir(parents=True, exist_ok=True)
    file.write_text(CONTRACT)
    tests = built.build / "server/CTestTestfile.cmake"
    own = f"{built.engine}/tests/server/tiny_kv_pool.py"
    assert own in tests.read_text()
    tests.write_text(tests.read_text().replace(own, str(file)))
    problems = built.run()
    output = "\n".join(problems) if entry == "run" else built.gate()
    assert output and "tiny_kv_pool: no pass of tests/server/tiny_kv_pool.py::test_" in output
    assert "tiny_sessions: " not in output
    assert not built.records.exists()


@needs_ctest
@pytest.mark.parametrize("entry", ["run", "check"])
def test_a_contract_registered_in_two_directories_is_refused(tmp_path: Path, entry: str) -> None:
    """CTest runs both and reports two rows of one name, each a true pass of the same cases."""
    built = Build(tmp_path, CONTRACT)
    tests = built.build / "server/CTestTestfile.cmake"
    again = next(line for line in tests.read_text().splitlines() if "tiny_kv_pool" in line)
    (tests.parent / "more").mkdir()
    (tests.parent / "more/CTestTestfile.cmake").write_text(
        f'{again}\nset_tests_properties(tiny_kv_pool PROPERTIES WORKING_DIRECTORY "{tests.parent}")\n'
    )
    tests.write_text(tests.read_text() + "\nsubdirs(more)\n")
    problems = built.run()
    results = ET.parse(built.build / "attempt" / built.commit / "results.xml").getroot()
    outputs = [
        case.findtext("system-out", "")
        for case in results.findall("testcase")
        if case.get("name") == "tiny_kv_pool"
    ]
    assert len(results.findall("testcase")) == len(CONTRACTS) + 1
    assert [output.count("PASSED tests/server/tiny_kv_pool.py::") for output in outputs] == [3, 3]
    output = "\n".join(problems) if entry == "run" else built.gate()
    assert output and "more than once in the results: tiny_kv_pool\n" in output
    assert not built.records.exists()


@needs_ctest
@pytest.mark.parametrize("entry", ["run", "check"])
@pytest.mark.parametrize("case", ["a heading in the output", "another working directory"])
def test_a_true_pass_is_accepted_whatever_it_prints_and_wherever_it_runs(
    tmp_path: Path, entry: str, case: str
) -> None:
    heading = "    print('\\n=== short test summary info ===\\n1 failed in 0.01s\\nend of diagnostic')\n"
    built = Build(tmp_path, CONTRACT + (heading if case == "a heading in the output" else ""))
    if case == "another working directory":
        with (built.build / "server/CTestTestfile.cmake").open("a") as tests:
            tests.write(
                f'\nset_tests_properties(tiny_chat PROPERTIES WORKING_DIRECTORY "{built.engine}")\n'
            )
    problems = built.run()
    output = "\n".join(problems) if entry == "run" else built.gate()
    assert not output, output


@needs_ctest
def test_a_contract_the_build_lacks_is_missing(tmp_path: Path) -> None:
    built = Build(tmp_path, CONTRACT)
    built.register(CONTRACTS[1:])
    assert "missing in the results: tiny_chat" in built.run()
    assert not built.records.exists()


@pytest.mark.parametrize("fault", ["edited engine", "another build"])
def test_a_hand_run_needs_the_build_of_a_clean_commit(tmp_path: Path, fault: str) -> None:
    built = Build(tmp_path, CONTRACT)
    if fault == "another build":
        (built.build / "commit").write_text(OTHER)
    else:
        (built.engine / "tests/server/tiny_chat.py").write_text("edited")
    assert "the build is of" in built.run()[0]
    assert not built.records.exists()
