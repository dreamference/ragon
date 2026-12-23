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
PIN = "a" * 40
OTHER = "b" * 40
PASS = "....                                  [100%]\n4 passed in 0.01s\n"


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


@pytest.mark.parametrize("change", [None, "new", *CONTRACTS])
def test_required_set_must_equal_the_engines_own_list(tmp_path: Path, change: str | None) -> None:
    names = {*CONTRACTS, "api"} ^ ({"tiny_new"} if change == "new" else {change} - {None})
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
        assert ("tiny_new" if change == "new" else change) in result.stdout


def report(outputs: dict[str, str | None], status: dict[str, str] | None = None) -> bytes:
    """A CTest JUnit report."""
    suite = ET.Element("testsuite")
    for name, output in outputs.items():
        state = (status or {}).get(name, "run")
        case = ET.SubElement(suite, "testcase", name=name, status=state)
        if state == "notrun":  # "disabled" stands alone, so the status itself has to be read
            ET.SubElement(case, "skipped")
        if output is not None:
            ET.SubElement(case, "system-out").text = output
    return ET.tostring(suite)


class HandRun:
    """A product commit that pins an engine, with one recorded hand run."""

    def __init__(self, root: Path) -> None:
        self.root = root
        (root / "scripts").mkdir()
        shutil.copy(SCRIPT, root / "scripts")
        for command in (
            ["init", "-q"],
            ["update-index", "--add", "--cacheinfo", f"160000,{PIN},ragon-engine"],
            ["commit", "-qm", "fixture"],
        ):
            identity = ["-c", "user.name=fixture", "-c", "user.email=fixture@example.invalid"]
            subprocess.run(["git", *identity, *command], cwd=root, check=True)
        self.folder = root / ".github/engine-hand-runs" / PIN
        self.folder.mkdir(parents=True)
        self.write(report(dict.fromkeys(CONTRACTS, PASS)))

    def write(self, results: bytes, **changes: object) -> None:
        """Record these results, with a true checksum unless a change says otherwise."""
        self.sha256 = hashlib.sha256(results).hexdigest()
        record = {"engine_commit": PIN, "tests": list(CONTRACTS), "results_sha256": self.sha256}
        (self.folder / "results.xml").write_bytes(results)
        (self.folder / "record.json").write_text(json.dumps(record | changes))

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
    return HandRun(tmp_path)


def test_complete_record_passes_on_every_event(recorded: HandRun) -> None:
    assert recorded.gate("push") is None
    assert recorded.gate("pull_request") is None
    assert recorded.gate("workflow_dispatch", PIN, recorded.sha256) is None


@pytest.mark.parametrize(
    ("commit", "sha256", "error"),
    [
        (OTHER, None, "stale"),
        ("", None, "stale"),
        (PIN[:12], None, "stale"),
        (PIN, "0" * 64, "the manual start names"),
        (PIN, "", "the manual start names"),
        (PIN, "$(touch injected)", "the manual start names"),
    ],
)
def test_manual_start_must_name_this_pins_run(
    recorded: HandRun, commit: str, sha256: str | None, error: str
) -> None:
    given = recorded.sha256 if sha256 is None else sha256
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
        lambda run: run.write(report(dict.fromkeys(CONTRACTS, PASS)), engine_commit=OTHER),
        f"stale: the record is of engine {OTHER}",
    ),
    "edited results": (
        lambda run: run.write(report(dict.fromkeys(CONTRACTS, PASS)), results_sha256="0" * 64),
        "the record says",
    ),
    "empty results": (lambda run: run.write(b"<testsuite/>"), "missing in the results: tiny_chat"),
    "partial list": (
        lambda run: run.write(report(dict.fromkeys(CONTRACTS, PASS)), tests=CONTRACTS[1:]),
        "missing in the record's test list: tiny_chat",
    ),
    "unknown contract": (
        lambda run: run.write(report(dict.fromkeys((*CONTRACTS, "tiny_new"), PASS))),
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


@pytest.mark.parametrize("missing", CONTRACTS)
def test_every_contract_must_be_in_the_results(recorded: HandRun, missing: str) -> None:
    recorded.write(report({name: PASS for name in CONTRACTS if name != missing}))
    output = recorded.gate()
    assert output and f"missing in the results: {missing}\n" in output


@pytest.mark.parametrize("status", ["fail", "notrun", "disabled"])
def test_ctest_status_other_than_run_is_refused(recorded: HandRun, status: str) -> None:
    recorded.write(report(dict.fromkeys(CONTRACTS, PASS), {"tiny_drafter": status}))
    output = recorded.gate()
    assert output and "tiny_drafter: " in output


@pytest.mark.parametrize(
    ("output", "error"),
    [
        ("=== 2 passed, 1 warning in 61.00s (0:01:01) ===", None),
        ("2 passed, 3 subtests passed in 0.01s", None),
        ("1 passed, 1 skipped, 2 warnings in 0.01s", "pytest reports 1 skipped"),
        ("1 failed, 1 passed in 0.01s", "pytest reports 1 failed"),
        ("1 passed, 1 error in 0.01s", "pytest reports 1 error"),
        ("1 passed, 1 xfailed in 0.01s", "pytest reports 1 xfailed"),
        ("1 passed, 1 xpassed in 0.01s", "pytest reports 1 xpassed"),
        ("1 passed, 3 deselected in 0.01s", "pytest reports 3 deselected"),
        ("1 passed, 1 rerun in 0.01s", "pytest reports 1 rerun"),
        ("0 passed in 0.01s", "pytest passed no case"),
        ("1 warning in 0.01s", "pytest passed no case"),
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
def test_every_case_of_a_contract_must_have_passed(
    recorded: HandRun, output: str | None, error: str | None
) -> None:
    recorded.write(report(dict.fromkeys(CONTRACTS, PASS) | {"tiny_chat": output}))
    result = recorded.gate()
    if error is None:
        assert result is None
    else:
        assert result and f"tiny_chat: {error}" in result


def test_committed_records_prove_their_own_engine_only() -> None:
    records = ROOT / ".github/engine-hand-runs"
    for folder in records.iterdir():
        digest = json.loads((folder / "record.json").read_text())["results_sha256"]
        assert hand_run.check(records, folder.name, folder.name, digest) == []
        assert hand_run.check(records, PIN, folder.name, digest)[0].startswith("stale")


@pytest.mark.skipif(shutil.which("ctest") is None, reason="CTest is not installed")
@pytest.mark.parametrize("fault", [None, "skip", "fail", "absent", "dirty", "other build"])
def test_hand_run_records_what_ctest_did(tmp_path: Path, fault: str | None) -> None:
    engine, build, records = (tmp_path / name for name in ("engine", "build", "records"))
    (build / "server").mkdir(parents=True)
    engine.mkdir()
    (engine / "source").write_text("built")
    git = ["git", "-C", str(engine), "-c", "user.name=f", "-c", "user.email=f@example.invalid"]
    for command in (["init", "-q"], ["add", "source"], ["commit", "-qm", "fixture"]):
        subprocess.run([*git, *command], check=True)
    commit = subprocess.check_output([*git, "rev-parse", "HEAD"], text=True).strip()
    # More than CTest's default limit of 1,024 bytes stands before pytest's closing summary.
    contract = "    print('x' * 2048, Path.home(), socket.gethostname())\n"
    contract += {"skip": "    pytest.skip('case')\n", "fail": "    assert False\n"}.get(
        fault or "", ""
    )
    (build / "server/test_contract.py").write_text(
        "import socket\nfrom pathlib import Path\nimport pytest\n\n"
        "def test_reply():\n    pass\n\ndef test_contract():\n" + contract
    )
    names = CONTRACTS[1:] if fault == "absent" else CONTRACTS
    (build / "server/CTestTestfile.cmake").write_text(
        "\n".join(
            f'add_test({name} "{Path(sys.executable).as_posix()}" -m pytest -q -s test_contract.py)'
            for name in names
        )
    )
    (build / "server/ragon-serve").write_text("server")
    (build / "registered.json").write_text(json.dumps({"tests": [{"name": n} for n in names]}))
    (build / "commit").write_text(OTHER if fault == "other build" else commit)
    if fault == "dirty":
        (engine / "source").write_text("edited")

    problems = hand_run.run(engine, build, records)

    if fault in {"dirty", "other build"}:
        assert problems and not records.exists()
        return
    assert hand_run.check(records, commit, commit, None) == problems
    expected = {"skip": "tiny_chat: pytest reports 1 skipped", "fail": "tiny_chat: failed",
                "absent": "missing in the results: tiny_chat"}  # fmt: skip
    assert expected[fault] in problems if fault else problems == []
    results = (records / commit / "results.xml").read_text()
    assert "x" * 2048 in results
    assert str(Path.home()) not in results and socket.gethostname() not in results
