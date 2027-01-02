"""The pinned engine's real-server contracts: hosted jobs only, and no GPU run that is missing may look passed."""

import functools
import hashlib
import json
import os
import py_compile
import shutil
import socket
import subprocess
import sys
import venv
import xml.etree.ElementTree as ET
from collections.abc import Callable, Iterator
from pathlib import Path
from typing import Any, Final

import pytest
import yaml

from scripts import engine_hand_run as hand_run

ROOT = Path(__file__).resolve().parents[1]
WORKFLOW = ROOT / ".github/workflows/engine-chat.yml"
SCRIPT = ROOT / "scripts/engine_hand_run.py"
PLUGIN = ROOT / "scripts/engine_hand_run_plugin"
BUILD = ROOT / "scripts/engine_server_build.sh"
# tiny_chat, whose record the tests below break, stands first.
CONTRACTS = (
    "tiny_chat",
    "tiny_app_server",
    "tiny_beside",
    "tiny_chat_fields",
    "tiny_context_limit",
    "tiny_drafter",
    "tiny_drafter_routes",
    "tiny_fairness",
    "tiny_flags",
    "tiny_http",
    "tiny_kv_fp8",
    "tiny_kv_pool",
    "tiny_memory_gate",
    "tiny_paged_flat",
    "tiny_prefix_store",
    "tiny_ragon_run",
    "tiny_repetition",
    "tiny_request_span",
    "tiny_sessions",
    "tiny_structured",
    "tiny_tokenizer",
)
OTHER = "b" * 40


def workflow() -> dict:
    return yaml.safe_load(WORKFLOW.read_text(encoding="utf-8"))


def test_hand_run_documents_enough_available_host_memory() -> None:
    """The tiny server needs scratch space in addition to its host reserve."""
    page = (ROOT / "docs/dev/engine-hand-run.md").read_text(encoding="utf-8")
    assert "at least 23 GiB of available host memory" in page


def test_triggers_cover_release_lines_the_engine_pin_and_a_manual_start() -> None:
    events = workflow()[True]  # PyYAML reads the unquoted "on" key as True.
    assert set(events) == {"push", "pull_request", "merge_group", "workflow_dispatch"}
    assert set(events["push"]) == {"branches", "paths"}
    assert set(events["push"]["branches"]) == {"main", "next/**"}
    assert events["pull_request"] is None
    assert set(events["push"]["paths"]) == {
        "ragon-engine",
        ".gitmodules",
        ".github/engine-hand-runs/**",
        ".github/workflows/engine-chat.yml",
        "scripts/engine_hand_run.py",
        "scripts/engine_hand_run_plugin/**",
        "scripts/engine_server_build.sh",
        "scripts/required_ci_jobs.py",
    }
    inputs = events["workflow_dispatch"]["inputs"]
    assert set(inputs) == {"engine_commit", "results_sha256"}
    assert all(item["required"] and "default" not in item for item in inputs.values())


def test_no_job_waits_for_our_runner_and_only_a_green_selection_skips_one() -> None:
    jobs = workflow()["jobs"]
    assert set(jobs) == {"select", "server-build", "gpu-hand-run"}
    select = jobs.pop("select")
    assert "needs" not in select
    assert select["outputs"] == {"run": "${{ steps.paths.outputs.run }}"}
    for part in [select, *select["steps"]]:
        assert "if" not in part and "continue-on-error" not in part
    for job in [select, *jobs.values()]:
        assert job["runs-on"] == "ubuntu-24.04"
    for job in jobs.values():
        assert job["needs"] == "select"
        assert job["if"] == (
            "${{ !cancelled() && (needs.select.result != 'success' || "
            "needs.select.outputs.run != 'false') }}"
        )
        guard, *steps = job["steps"]
        assert guard["if"] == (
            "${{ needs.select.result != 'success' || needs.select.outputs.run != 'true' }}"
        )
        rejection = subprocess.run(
            ["bash", "-eo", "pipefail", "-c", guard["run"]],
            check=False,
            capture_output=True,
            text=True,
        )
        assert rejection.returncode != 0 and "::error::" in rejection.stdout
        assert "continue-on-error" not in job and "continue-on-error" not in guard
        for part in steps:
            assert "if" not in part and "continue-on-error" not in part


@pytest.mark.parametrize("event", ["push", "workflow_dispatch"])
def test_a_push_past_the_filter_and_a_manual_start_run_the_jobs(tmp_path: Path, event: str) -> None:
    [step] = [s for s in workflow()["jobs"]["select"]["steps"] if s.get("id") == "paths"]
    git(tmp_path, "init", "-q")
    git(tmp_path, "commit", "-q", "--allow-empty", "-m", "head")
    (tmp_path / "scripts").mkdir()
    shutil.copy(ROOT / "scripts/required_ci_jobs.py", tmp_path / "scripts")
    env = {
        **os.environ,
        "GITHUB_EVENT_NAME": event,
        "BASE_SHA": "",
        "HEAD_SHA": git(tmp_path, "rev-parse", "HEAD"),
        "GITHUB_OUTPUT": str(tmp_path / "output"),
    }
    subprocess.run(
        ["bash", "-eo", "pipefail", "-c", step["run"]], cwd=tmp_path, env=env, check=True
    )
    assert (tmp_path / "output").read_text(encoding="utf-8") == "run=true\n"


def test_hosted_job_builds_the_server_and_compares_the_contracts() -> None:
    steps = workflow()["jobs"]["server-build"]["steps"]
    _guard, checkout, engine, _dependencies, server, contracts = steps
    assert checkout["uses"].startswith("actions/checkout@")
    assert engine["run"] == "git submodule update --init --depth 1 ragon-engine"
    assert server["run"] == 'bash scripts/engine_server_build.sh ragon-engine "$RUNNER_TEMP/engine"'
    assert contracts["run"] == (
        'python3 scripts/engine_hand_run.py list "$RUNNER_TEMP/engine/registered.json"'
    )
    build = BUILD.read_text(encoding="utf-8")
    assert "set -euo pipefail" in build
    assert "-DRAGON_SERVE_MINI_HTTP=ON -DRAGON_GRAMMAR=ON" in build
    assert "--target ragon-serve ragon-tokenize ragon-template ragon-run ragon-cuda-watch" in build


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


# What `ragon` is built from, and the builder.
PROGRAM_SOURCE = ("codex-patches", "contracts", "desktop", "dreamference", "ragon-rs")
PROGRAM = hashlib.sha256(b"program").hexdigest()
SERVER = hashlib.sha256(b"server").hexdigest()
# What a build or a package manager leaves under it. The builder's key leaves it out, and so does the copy below.
BUILD_OUTPUT: Final = ("target", "__pycache__", "node_modules", "dist")
# How often the copy may be taken: a file that another test takes away can vanish under it.
COPIES: Final = 3


@pytest.fixture(autouse=True)
def _no_release_version(monkeypatch: pytest.MonkeyPatch) -> None:
    """Bug #2416: the builder puts RAGON_VERSION into the build key; the workflow's step runs without it.

    A shell that sets it (a release build host) made the program key of a test differ from the one the step computes.
    """
    monkeypatch.delenv("RAGON_VERSION", raising=False)


@pytest.fixture(autouse=True)
def _one_known_failure(monkeypatch: pytest.MonkeyPatch) -> None:
    """List this file's own known failure, whatever the product lists for the engine it pins."""
    monkeypatch.setattr(hand_run, "KNOWN_FAILURES", {KNOWN: 1314})


@pytest.fixture(scope="module")
def program_source(tmp_path_factory: pytest.TempPathFactory) -> Iterator[Path]:
    """This run's own copy of what `ragon` is built from, as one commit that pins `codex` as this checkout does.

    `checkout_key()` reads the checkout its file lies in, every time it is asked: here in the worker's own
    process, and again in the process of the workflow's step, which reaches the same folders through the links
    of its checkout. Taken from the repository itself, the two answers drift apart under `pytest -n auto`: a
    file that another test adds to or takes out of `ragon-rs/` or `desktop/ui/` between two asks makes the step
    report the checkout's own program as stale, and a run refuse to start. So the repository is read once. Every
    worker copies it at its first case here, without the output of builds, and every key comes from that copy.
    It is too large to leave behind with the other temporaries of a run, and goes when the last case here ends;
    a worker that comes back here after another module takes a new one, and asks the key anew.
    """
    program_key.cache_clear()
    yield from copied_program_source(tmp_path_factory)


def copied_program_source(tmp_path_factory: pytest.TempPathFactory) -> Iterator[Path]:
    """The work of `program_source`, apart from it so that a test can run it on another tree."""
    # Only git can name the pin of codex, which the build key needs.
    if not (ROOT / ".git").exists():
        pytest.skip("not a git checkout")
    folder = tmp_path_factory.mktemp("program-source")
    for attempt in range(COPIES):
        try:
            for name in PROGRAM_SOURCE:
                shutil.copytree(
                    ROOT / name,
                    folder / name,
                    symlinks=True,
                    ignore=shutil.ignore_patterns(*BUILD_OUTPUT),
                )
        except OSError:  # a file that another test took away vanished under the copy
            if attempt == COPIES - 1:
                raise
            shutil.rmtree(folder, ignore_errors=True)
            folder.mkdir()
        else:
            break
    git(folder, "init", "-q")
    pin = git(ROOT, "rev-parse", "HEAD:codex")
    git(folder, "update-index", "--add", "--cacheinfo", f"160000,{pin},codex")
    git(folder, "commit", "--allow-empty", "-qm", "what ragon is built from")
    yield folder
    shutil.rmtree(folder, ignore_errors=True)


@pytest.fixture(autouse=True)
def _own_checkout(monkeypatch: pytest.MonkeyPatch, program_source: Path) -> None:
    """The script asks the copy for the key, in this process as in the step's."""
    monkeypatch.setattr(hand_run, "ROOT", program_source)


@functools.cache
def program_key() -> str:
    """The build key of the program of `program_source`, this run's own copy of the checkout.

    Kept from the first ask: a case writes the record and the stamp with it, and its run and its step must be
    asked with the same key.
    """
    return hand_run.checkout_key()


def report(outputs: dict[str, str | None], status: dict[str, str] | None = None) -> bytes:
    """A CTest JUnit report."""
    states = {name: (status or {}).get(name, "run") for name in outputs}
    counted = list(states.values())
    suite = ET.Element(
        "testsuite",
        tests=str(len(states)),
        failures=str(counted.count("fail")),
        disabled=str(counted.count("disabled")),
        skipped=str(counted.count("notrun")),
    )
    for name, output in outputs.items():
        state = states[name]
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
        own = f"\n\n{KNOWN_BUG}" if name == "tiny_http" else ""
        (folder / f"tests/server/{name}.py").write_text(contract + own)
    # As in the engine: pytest then names a contract's file from this folder, not from the engine's root.
    (folder / "tests/server/pytest.ini").write_text("[pytest]\npython_files = test_*.py\n")
    (folder / ".gitignore").write_text("__pycache__/\n")
    git(folder, "init", "-q")
    git(folder, "add", ".")
    git(folder, "commit", "-qm", "fixture")
    return git(folder, "rev-parse", "HEAD")


# The one case that may fail in these tests, for the bug listed with it, and what pytest reports of it.
KNOWN = "tests/server/tiny_http.py::test_spec_stats_give_each_drafters_verify_time"
KNOWN_BUG = (
    "import pytest\n\n@pytest.mark.xfail(strict=True, reason='bug #1314: a gap')\n"
    "def test_spec_stats_give_each_drafters_verify_time():\n    assert False\n"
)
GAP = "xfail: bug #1314: a gap"
FOUR_CASES = (
    "import pytest\n\n@pytest.mark.parametrize('n', range(3))\ndef test_reply(n):\n    pass\n\n"
    "def test_stream():\n    pass\n"
)
CASES = ["test_reply[0]", "test_reply[1]", "test_reply[2]", "test_stream"]


PHASES = ("setup", "call", "teardown")


def pytest_run(name: str, cases: list[str] = CASES, file: str = "", code: object = 0) -> dict:
    """What a hand run records of a contract's pytest process, all of whose `cases` passed."""
    path = f"tests/server/{file or name}.py"
    reports = [[f"{path}::{case}", phase, "passed"] for case in cases for phase in PHASES]
    if name == "tiny_http":
        reports += [[KNOWN, phase, GAP if phase == "call" else "passed"] for phase in PHASES]
    return {"test": name, "exit": code, "reports": reports}


PASSES: dict[str, str | None] = dict.fromkeys(CONTRACTS, "....  [100%]\n4 passed in 0.01s\n")


def with_chat(*runs: dict) -> list[dict]:
    """The processes of a complete run, with `runs` in place of tiny_chat's one."""
    return [*runs, *map(pytest_run, CONTRACTS[1:])]


LINE = "next/0.9.12"


class HandRun:
    """A product line, and on it the change that pins an engine with one recorded hand run."""

    def __init__(self, root: Path, engine: Path, source: Path) -> None:
        """Build the line for the program of `source`, a checkout of what `ragon` is built from (`program_source`).

        Its links lead there, not to this repository: the step's own process finds the copy through them, and so
        computes the key this process does, whatever another test does to the repository meanwhile.
        """
        self.source = source
        self.key = program_key()
        self.root = root
        (root / "scripts").mkdir(parents=True)
        # The check runs this copy as a process of its own, out of reach of `_one_known_failure`.
        main = '\nif __name__ == "__main__":\n'
        script = SCRIPT.read_text()
        assert script.count(main) == 1
        listed = f"\nKNOWN_FAILURES = {hand_run.KNOWN_FAILURES!r}\n"
        (root / "scripts" / SCRIPT.name).write_text(script.replace(main, listed + main))
        shutil.copytree(PLUGIN, root / "scripts" / PLUGIN.name)
        shutil.copytree(engine, root / "ragon-engine")
        self.pin = git(engine, "rev-parse", "HEAD")
        git(root, "init", "-q")
        git(root, "symbolic-ref", "HEAD", "refs/heads/work")
        for name in PROGRAM_SOURCE:
            (root / name).symlink_to(source / name)
        codex = git(source, "rev-parse", "HEAD:codex")
        git(root, "update-index", "--add", "--cacheinfo", f"160000,{codex},codex")
        self.move_pin(OTHER)
        self.before = self.commit()
        self.move_pin(self.pin)
        self.folder = root / ".github/engine-hand-runs" / self.pin
        self.folder.mkdir(parents=True)

    def move_pin(self, commit: str) -> None:
        git(self.root, "update-index", "--add", "--cacheinfo", f"160000,{commit},ragon-engine")

    def commit(self) -> str:
        """Commit the pin and the records as they are now."""
        git(
            self.root,
            "add",
            "--all",
            *(p for p in ("scripts", ".github") if (self.root / p).exists()),
        )
        git(self.root, "commit", "--allow-empty", "-qm", "fixture")
        return git(self.root, "rev-parse", "HEAD")

    def land(self) -> None:
        """Put what is there now on the line; what follows is another change."""
        self.before = self.commit()

    def branch(self, name: str, commit: str) -> None:
        """What GitHub has as this branch."""
        git(self.root, "update-ref", f"refs/heads/{name}", commit)

    def merge(self, *parents: str) -> str:
        """A merge of these commits with the files as they are now."""
        tree = git(self.root, "rev-parse", f"{self.commit()}^{{tree}}")
        links = [word for parent in parents for word in ("-p", parent)]
        return git(self.root, "commit-tree", tree, *links, "-m", "merge")

    def newer_pin(self, branch: str) -> str:
        """A commit on top of `branch` that pins another engine."""
        kept = git(self.root, "rev-parse", "HEAD")
        git(self.root, "read-tree", branch)
        self.move_pin(OTHER)
        tree = git(self.root, "write-tree")
        git(self.root, "read-tree", kept)
        return git(self.root, "commit-tree", tree, "-p", branch, "-m", "newer pin")

    def write(self, results: bytes, runs: object = None, **changes: object) -> None:
        """Record these results, with a true checksum unless a change says otherwise; None leaves a field out."""
        pytests = json.dumps([pytest_run(name) for name in CONTRACTS] if runs is None else runs)
        program = {
            "server_sha256": SERVER,
            "ragon_build_key": self.key,
            "ragon_sha256": PROGRAM,
        }
        proven = " ".join(str((program | changes)[name]) for name in program)
        self.sha256 = hashlib.sha256(results + f"{pytests}{proven}\n".encode()).hexdigest()
        record = (
            program
            | {
                "engine_commit": self.pin,
                "tests": list(CONTRACTS),
                "results_sha256": self.sha256,
                "ctest_exit": 0,
            }
            | changes
        )
        (self.folder / "results.xml").write_bytes(results)
        (self.folder / "pytest.json").write_text(pytests)
        (self.folder / "record.json").write_text(
            json.dumps({name: value for name, value in record.items() if value is not None})
        )

    def edit(self, **changes: object) -> None:
        """Change the record alone, as a hand would."""
        file = self.folder / "record.json"
        file.write_text(json.dumps(json.loads(file.read_text()) | changes))

    def change_program_source(self) -> None:
        """Give this product one more patch than the program was built with."""
        patches = self.root / "codex-patches"
        patches.unlink()
        shutil.copytree(self.source / "codex-patches", patches)
        (patches / "9999-new.patch").write_text("new")

    def gate(
        self,
        event: str = "push",
        commit: str = "",
        sha256: str = "",
        before: str | None = None,
        line: str = LINE,
    ) -> str | None:
        """Run the workflow's own step for the change of `line` since `before`; None when it passes, else its output."""
        _guard, checkout, _engine, _pytest, step = workflow()["jobs"]["gpu-hand-run"]["steps"]
        assert step["env"] == {
            "BEFORE": "${{ github.event.before }}",
            "DEFAULT_BRANCH": "${{ github.event.repository.default_branch }}",
            "HAND_RUN_COMMIT": "${{ inputs.engine_commit }}",
            "HAND_RUN_SHA256": "${{ inputs.results_sha256 }}",
        }
        assert "${{" not in step["run"]
        head = self.commit()
        if event == "pull_request":  # GitHub checks out the merge of the pull request into its line
            tree = f"{head}^{{tree}}"
            head = git(self.root, "commit-tree", tree, "-p", self.before, "-p", head, "-m", "merge")
        else:  # by the time the check runs, the branch has what was pushed
            self.branch(line, head)
        git(self.root, "update-ref", "refs/heads/checked", head)
        # A checkout as the runner has it: only the commits that actions/checkout was asked for.
        self.checkout = self.root.with_name(f"checkout-{len(list(self.root.parent.iterdir()))}")
        depth = f"--depth={checkout['with']['fetch-depth']}"
        source = self.root.as_uri()
        subprocess.check_call(
            ["git", "clone", "-q", depth, "--branch=checked", source, str(self.checkout)]
        )
        (self.checkout / "ragon-engine").rmdir()
        for name in ("ragon-engine", *PROGRAM_SOURCE):
            source_path, copy = self.root / name, self.checkout / name
            if source_path.is_symlink():
                copy.symlink_to(source_path.readlink())
            else:
                shutil.copytree(source_path, copy)
        result = subprocess.run(
            ["bash", "-eo", "pipefail", "-c", step["run"]],
            cwd=self.checkout,
            env={
                "PATH": f"{Path(sys.executable).parent}:/usr/bin:/bin",
                "GITHUB_EVENT_NAME": event,
                "GITHUB_REF_NAME": "7/merge" if event == "pull_request" else line,
                "GITHUB_BASE_REF": line if event == "pull_request" else "",
                "BEFORE": (before or self.before) if event == "push" else "",
                "DEFAULT_BRANCH": "main",
                "HAND_RUN_COMMIT": commit,
                "HAND_RUN_SHA256": sha256,
            },
            capture_output=True,
            text=True,
            check=False,
        )
        self.log = result.stdout + result.stderr
        return None if result.returncode == 0 else self.log


@pytest.fixture
def recorded(tmp_path: Path, program_source: Path) -> HandRun:
    engine_with(tmp_path / "engine", FOUR_CASES)
    run = HandRun(tmp_path / "product", tmp_path / "engine", program_source)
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
    assert not (recorded.checkout / "injected").exists()


BROKEN: dict[str, tuple[Callable[[HandRun], object], str]] = {
    "no record": (lambda run: shutil.rmtree(run.folder), "no hand run on a GB10 is recorded"),
    "no results": (lambda run: (run.folder / "results.xml").unlink(), "results.xml is missing"),
    "a record from before pytest.json": (
        lambda run: (run.folder / "pytest.json").unlink(),
        "pytest.json is missing",
    ),
    "edited cases": (
        lambda run: (run.folder / "pytest.json").write_text("[]"),
        "the record says",
    ),
    "cases that are no list": (lambda run: run.write(report(PASSES), 7), "cannot be read"),
    "a process without cases": (
        lambda run: run.write(report(PASSES), with_chat({"test": "tiny_chat", "exit": 0})),
        "cannot be read: KeyError('reports')",
    ),
    "a report cut short": (
        lambda run: run.write(
            report(PASSES), with_chat({"test": "tiny_chat", "exit": 0, "reports": [["x", "call"]]})
        ),
        "cannot be read",
    ),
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
    "empty results": (
        lambda run: run.write(b"<testsuite/>"),
        "missing in the results: tiny_app_server, tiny_beside, tiny_chat, ",
    ),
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
    "no server digest": (
        lambda run: run.write(report(PASSES), server_sha256=None),
        "cannot be read: KeyError('server_sha256')",
    ),
    "the digest of another server": (
        lambda run: run.edit(server_sha256="0" * 64),
        "the record says",
    ),
    "no program digest": (
        lambda run: run.write(report(PASSES), ragon_sha256=None),
        "cannot be read: KeyError('ragon_sha256')",
    ),
    "no program key": (
        lambda run: run.write(report(PASSES), ragon_build_key=None),
        "cannot be read: KeyError('ragon_build_key')",
    ),
    "the digest of another program": (
        lambda run: run.edit(ragon_sha256=hashlib.sha256(b"another").hexdigest()),
        "the record says",
    ),
    "an older program": (
        lambda run: run.write(report(PASSES), ragon_build_key="064c6b8c737f-000000000000"),
        "stale: the ragon program has build key '064c6b8c737f-000000000000'",
    ),
    "a program source changed since": (
        lambda run: run.change_program_source(),
        "stale: the ragon program has build key",
    ),
    "edited engine": (
        lambda run: (run.root / "ragon-engine/tests/server/tiny_chat.py").write_text("edited"),
        "is not a clean checkout",
    ),
    "unknown contract": (
        lambda run: run.write(report(PASSES | {"tiny_new": None})),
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


NEW_BRANCH = "0" * 40
LANDED = "No fault, the pin and its record have landed before: stale: the ragon program"


@pytest.mark.parametrize("event", ["push", "pull_request"])
@pytest.mark.parametrize("change", ["pin and record", "pin", "record", "an earlier commit"])
def test_a_change_of_the_pin_or_its_record_needs_the_key_of_the_program(
    recorded: HandRun, event: str, change: str
) -> None:
    recorded.change_program_source()
    if change == "pin":  # back to an engine whose record is there already
        recorded.move_pin(OTHER)
        recorded.land()
        recorded.move_pin(recorded.pin)
    elif change == "record":
        recorded.land()
        recorded.write(report(PASSES), started="later")
    elif change == "an earlier commit":  # the pin is not the last commit of the push
        recorded.commit()
        recorded.commit()
    output = recorded.gate(event)
    assert output and "::error::stale: the ragon program has build key" in output
    assert "No fault" not in output


@pytest.mark.parametrize("event", ["push", "pull_request", "workflow_dispatch"])
def test_a_later_change_of_the_program_is_one_line_in_the_log(
    recorded: HandRun, event: str
) -> None:
    recorded.land()
    recorded.change_program_source()
    recorded.commit()  # so that the commit before the push is not in a checkout of depth 2
    recorded.commit()
    assert recorded.gate(event, recorded.pin, recorded.sha256) is None
    assert recorded.log.count(LANDED) == 1 and "::error::" not in recorded.log


@pytest.mark.parametrize("behind", [False, True], ids=["main as it was", "main moved on"])
def test_a_new_branch_takes_the_pin_of_main_without_its_key(
    recorded: HandRun, behind: bool
) -> None:
    recorded.land()
    recorded.branch("main", recorded.before)
    if behind:
        tree = f"{recorded.before}^{{tree}}"
        later = git(recorded.root, "commit-tree", tree, "-p", recorded.before, "-m", "later")
        recorded.branch("main", later)
    recorded.change_program_source()
    recorded.commit()
    recorded.commit()
    assert recorded.gate(before=NEW_BRANCH) is None
    assert recorded.log.count(LANDED) == 1 and "::error::" not in recorded.log


@pytest.mark.parametrize("pin_in", ["the last commit", "an earlier commit", "another new branch"])
def test_a_new_branch_that_brings_a_pin_needs_the_key(recorded: HandRun, pin_in: str) -> None:
    recorded.branch("main", recorded.before)
    if pin_in != "the last commit":
        recorded.commit()
    recorded.change_program_source()
    if pin_in == "another new branch":  # pushed together with this one
        recorded.branch("next/0.9.14", recorded.commit())
    output = recorded.gate(before=NEW_BRANCH)
    assert output and "::error::stale: the ragon program" in output


@pytest.mark.parametrize("main", ["missing", "without a common commit"])
def test_a_new_branch_that_cannot_be_compared_needs_the_key(recorded: HandRun, main: str) -> None:
    recorded.land()
    if main != "missing":
        tree = f"{recorded.before}^{{tree}}"
        recorded.branch("main", git(recorded.root, "commit-tree", tree, "-m", "apart"))
    assert recorded.gate(before=NEW_BRANCH) is None, "the key fits"
    recorded.change_program_source()
    output = recorded.gate(before=NEW_BRANCH)
    assert output and "::error::stale: the ragon program" in output


@pytest.mark.parametrize(
    "case",
    [
        "the last commit",
        "an earlier commit",
        "another new branch",
        "missing",
        "without a common commit",
    ],
)
def test_new_branch_cases_pass_when_git_defaults_to_main(
    tmp_path: Path, monkeypatch: pytest.MonkeyPatch, case: str, program_source: Path
) -> None:
    gitconfig = tmp_path / "gitconfig"
    gitconfig.write_text("[init]\n\tdefaultBranch = main\n", encoding="utf-8")
    monkeypatch.setenv("GIT_CONFIG_GLOBAL", str(gitconfig))
    monkeypatch.setenv("GIT_CONFIG_NOSYSTEM", "1")
    engine_with(tmp_path / "engine", FOUR_CASES)
    run = HandRun(tmp_path / "product", tmp_path / "engine", program_source)
    run.write(report(PASSES))
    if case in ("missing", "without a common commit"):
        test_a_new_branch_that_cannot_be_compared_needs_the_key(run, case)
    else:
        test_a_new_branch_that_brings_a_pin_needs_the_key(run, case)


# The branch that takes the pin over, and the branch it landed on.
TAKES_OVER = {
    "an area line": (f"{LINE}-web-ui", LINE),
    "main": ("main", LINE),
}
BRINGS = {
    "an area line, another area line has it": (f"{LINE}-node", f"{LINE}-web-ui"),
    "an area line, another version has it": (f"{LINE}-node", "next/0.9.13"),
    "an area line, main has it": (f"{LINE}-node", "main"),
    "a release line, its area line has it": (LINE, f"{LINE}-web-ui"),
    "a release line, another version has it": (LINE, "next/0.9.13"),
    "main, an area line has it": ("main", f"{LINE}-web-ui"),
}


def merge_of_the_pin(recorded: HandRun, landed_on: str) -> str:
    """Put the pin on `landed_on`, then merge it into a branch with another program; that branch before the merge."""
    old = recorded.before
    recorded.land()
    recorded.branch(landed_on, recorded.before)
    recorded.change_program_source()
    git(recorded.root, "update-ref", "HEAD", recorded.merge(old, recorded.before))
    return old


@pytest.mark.parametrize("event", ["push", "pull_request"])
@pytest.mark.parametrize("moved_on", [False, True], ids=["line as it was", "line has a newer pin"])
@pytest.mark.parametrize("taker", TAKES_OVER)
def test_a_merge_that_takes_over_a_landed_pin_does_not_need_the_key(
    recorded: HandRun, taker: str, moved_on: bool, event: str
) -> None:
    line, landed_on = TAKES_OVER[taker]
    old = merge_of_the_pin(recorded, landed_on)
    if moved_on:
        recorded.branch(landed_on, recorded.newer_pin(landed_on))
    recorded.before = old
    assert recorded.gate(event, line=line) is None, recorded.log
    assert recorded.log.count(LANDED) == 1 and "::error::" not in recorded.log


@pytest.mark.parametrize("bringer", BRINGS)
def test_a_merge_of_a_pin_that_has_not_landed_needs_the_key(
    recorded: HandRun, bringer: str
) -> None:
    line, elsewhere = BRINGS[bringer]
    recorded.branch(LINE, recorded.before)
    old = merge_of_the_pin(recorded, elsewhere)
    output = recorded.gate(before=old, line=line)
    assert output and "::error::stale: the ragon program" in output


@pytest.mark.parametrize(
    "scenario",
    [
        ("takes_over", "push", False),
        ("takes_over", "pull_request", False),
        ("takes_over", "push", True),
        ("takes_over", "pull_request", True),
        ("not_landed", "push", False),
    ],
)
def test_merge_pin_onto_main_runs_without_bash4_mapfile(
    recorded: HandRun,
    tmp_path: Path,
    monkeypatch: pytest.MonkeyPatch,
    scenario: tuple[str, str, bool],
) -> None:
    case, event, moved_on = scenario
    bash32 = tmp_path / "bash32.sh"
    bash32.write_text("enable -n mapfile readarray\n", encoding="utf-8")
    real_run = subprocess.run

    def run_without_mapfile(*args: Any, **kwargs: Any) -> Any:
        if args and isinstance(args[0], list) and args[0][:1] == ["bash"]:
            env = dict(kwargs.get("env") or {})
            env["BASH_ENV"] = str(bash32)
            kwargs = {**kwargs, "env": env}
        return real_run(*args, **kwargs)

    monkeypatch.setattr(subprocess, "run", run_without_mapfile)
    if case == "takes_over":
        test_a_merge_that_takes_over_a_landed_pin_does_not_need_the_key(
            recorded, "main", moved_on, event
        )
    else:
        test_a_merge_of_a_pin_that_has_not_landed_needs_the_key(
            recorded, "main, an area line has it"
        )


def test_an_area_line_with_another_record_of_the_landed_pin_needs_the_key(
    recorded: HandRun,
) -> None:
    old = merge_of_the_pin(recorded, LINE)
    recorded.write(report(PASSES), started="later")
    output = recorded.gate(before=old, line=f"{LINE}-node")
    assert output and "::error::stale: the ragon program" in output


def test_an_area_line_without_its_release_line_needs_the_key(recorded: HandRun) -> None:
    old = merge_of_the_pin(recorded, "next/0.9.13")
    output = recorded.gate(before=old, line=f"{LINE}-node")
    assert output and "::error::stale: the ragon program" in output


@pytest.mark.parametrize("landed", [False, True], ids=["pin change", "later change"])
@pytest.mark.parametrize(
    "name", ["no program digest", "no program key", "the digest of another program"]
)
def test_the_program_must_be_named_whatever_changed(
    recorded: HandRun, name: str, landed: bool
) -> None:
    damage, error = BROKEN[name]
    damage(recorded)
    if landed:
        recorded.land()
        recorded.change_program_source()
    output = recorded.gate()
    assert output and error in output, output


def test_an_unknown_commit_before_the_push_is_a_fault(recorded: HandRun) -> None:
    recorded.land()
    assert recorded.gate(before=OTHER)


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
        report(PASSES).replace(b"testsuite", b"results"),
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
    "CTest counts another row": (
        edited(lambda suite: suite.set("tests", "12")),
        "CTest's totals are {'tests': '12'",
    ),
    "CTest counts a failure": (
        edited(lambda suite: suite.set("failures", "1")),
        "CTest's totals are ",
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
    recorded.write(report(dict.fromkeys(CONTRACTS[1:])), [])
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


CHAT = "tests/server/tiny_chat.py::"


def ending(case: str, phase: str, outcome: str) -> dict:
    """tiny_chat's process, in which one phase of a case had another outcome."""
    run = pytest_run("tiny_chat")
    run["reports"][run["reports"].index([CHAT + case, phase, "passed"])][2] = outcome
    return run


def without(case: str, phase: str) -> dict:
    """tiny_chat's process, in which one phase of a case has no report."""
    run = pytest_run("tiny_chat")
    run["reports"].remove([CHAT + case, phase, "passed"])
    return run


@pytest.mark.parametrize(
    ("runs", "error"),
    [
        ([pytest_run("tiny_chat", CASES[:3])], f"no pass of {CHAT}test_stream\n"),
        ([pytest_run("tiny_chat", [])], f"no pass of {CHAT}test_reply[0], {CHAT}test_reply[1]"),
        (
            [pytest_run("tiny_chat", [*CASES[:3], "test_other"])],
            f"no pass of {CHAT}test_stream; passed, but not one of its cases: {CHAT}test_other\n",
        ),
        (
            [pytest_run("tiny_chat", [*CASES, "test_stream"])],
            f"passed, but not one of its cases: {CHAT}test_stream\n",
        ),
        ([pytest_run("tiny_chat", file="tiny_sessions")], f"no pass of {CHAT}test_reply[0]"),
        ([], "0 pytest processes recorded, not 1\n"),
        ([pytest_run("tiny_chat")] * 2, "2 pytest processes recorded, not 1\n"),
        (
            [pytest_run("tiny_chat", CASES[:2]), pytest_run("tiny_chat", CASES[2:])],
            "2 pytest processes recorded, not 1\n",
        ),
        ([pytest_run("tiny_chat", code=None)], "its pytest did not finish\n"),
        ([pytest_run("tiny_chat", code=1)], "pytest's exit was 1, not 0\n"),
        ([pytest_run("tiny_chat", code=False)], "pytest's exit was False, not 0\n"),
        ([without("test_stream", "teardown")], f"no pass of {CHAT}test_stream\n"),
        ([without("test_stream", "call")], f"no pass of {CHAT}test_stream\n"),
        ([ending("test_stream", "setup", "skipped")], f"{CHAT}test_stream skipped in setup\n"),
        ([ending("test_stream", "call", "xfail")], f"{CHAT}test_stream xfail in call\n"),
        ([ending("test_stream", "teardown", "failed")], f"{CHAT}test_stream failed in teardown\n"),
    ],
    ids=[
        "fewer",
        "none",
        "another",
        "twice",
        "another file",
        "no process",
        "two processes",
        "two halves",
        "not finished",
        "exit 1",
        "exit false",
        "no teardown",
        "no call",
        "skipped",
        "xfail",
        "failed teardown",
    ],
)
def test_exactly_the_engines_cases_must_have_passed(
    recorded: HandRun, runs: list[dict], error: str
) -> None:
    recorded.write(report(PASSES), with_chat(*runs))
    result = recorded.gate()
    assert result and f"tiny_chat: {error}" in result


@pytest.mark.parametrize(
    ("phase", "outcome"),
    [
        ("call", "passed"),
        ("call", "xpass"),
        ("call", "xfail"),
        ("call", "skipped"),
        ("call", "failed"),
        ("call", "xfail: a gap"),
        ("call", "xfail: bug #99: a gap"),
        ("call", "xfail: bug #13140: a gap"),
        ("call", "xfail: reason: bug #1314: called in the test"),
        ("call", "xfail: [NOTRUN] bug #1314: a gap"),
        ("setup", GAP),
        ("teardown", GAP),
    ],
)
def test_a_listed_case_must_fail_for_its_own_bug(
    recorded: HandRun, phase: str, outcome: str
) -> None:
    runs = [pytest_run(name) for name in CONTRACTS]
    [report_of_it] = [row for run in runs for row in run["reports"] if row[:2] == [KNOWN, phase]]
    report_of_it[2] = outcome
    recorded.write(report(PASSES), runs)
    output = recorded.gate()
    assert output and f"tiny_http: {KNOWN} {outcome} in {phase}" in output


def test_the_bug_of_a_listed_case_excuses_no_other(recorded: HandRun) -> None:
    recorded.write(report(PASSES), with_chat(ending("test_stream", "call", GAP)))
    output = recorded.gate()
    assert output and f"tiny_chat: {CHAT}test_stream {GAP} in call" in output


@pytest.mark.parametrize(
    ("old", "new"),
    [
        (KNOWN_BUG, ""),
        ("test_spec_stats_give", "test_other_stats_give"),
        ("@pytest.mark.xfail(strict=True, reason='bug #1314: a gap')\n", ""),
        ("strict=True, ", ""),
        ("strict=True", "strict=False"),
        ("strict=True", "condition=True, strict=True"),
        ("xfail(strict", "xfail(True, strict"),
        ("#1314", "#1315"),
        ("#1314", "#13140"),
        ("reason='bug #1314: a gap'", "raises=AssertionError"),
    ],
)
def test_the_engine_must_mark_the_listed_case_itself(tmp_path: Path, old: str, new: str) -> None:
    """Read the mark from the engine, before the GPU is used and again when the record is checked."""
    engine = tmp_path / "engine"
    commit = engine_with(engine, FOUR_CASES)
    assert KNOWN in hand_run.source_cases(engine, commit)["tiny_http"]
    file = engine / "tests/server/tiny_http.py"
    assert file.read_text().count(old) == 1
    file.write_text(file.read_text().replace(old, new))
    git(engine, "commit", "-qam", "changed")
    with pytest.raises(SystemExit, match=r"#1314.*test_spec_stats_give_each_drafters_verify_time"):
        hand_run.source_cases(engine, git(engine, "rev-parse", "HEAD"))


def test_a_process_of_no_contract_is_refused(recorded: HandRun) -> None:
    recorded.write(report(PASSES), [*with_chat(pytest_run("tiny_chat")), pytest_run("")])
    output = recorded.gate()
    assert output == "::error::1 pytest processes that no contract registers\n"


def test_an_output_that_ctest_cut_is_refused(recorded: HandRun) -> None:
    cut = "[This part of the test output was removed since it exceeds the threshold of 9 bytes.]\n"
    recorded.write(report(PASSES | {"tiny_chat": f"a test prints\n{cut}4 passed in 0.01s\n"}))
    assert recorded.gate() is None
    recorded.write(report(PASSES | {"tiny_chat": f"....\n{cut}"}))
    output = recorded.gate()
    assert output and "tiny_chat: truncated CTest output" in output


def test_python_bytecode_under_ragon_rs_does_not_change_the_build_key(
    recorded: HandRun, tmp_path: Path
) -> None:
    ragon_rs = tmp_path / "ragon-rs"
    # A copy of its own: the test writes into it, and the key's walk does not follow linked folders.
    shutil.copytree(
        recorded.source / "ragon-rs",
        ragon_rs,
        symlinks=True,
        ignore=shutil.ignore_patterns("__pycache__", "target"),
    )
    (recorded.root / "ragon-rs").unlink()
    (recorded.root / "ragon-rs").symlink_to(ragon_rs)
    assert recorded.gate() is None, "the copy must have the run's key before the bytecode"
    bytecode = ragon_rs / "desk-env/bin/__pycache__/desk_limits.cpython-312.pyc"
    py_compile.compile(
        str(ragon_rs / "desk-env/bin/desk_limits.py"),
        cfile=str(bytecode),
        doraise=True,
    )
    assert bytecode.is_file()
    assert recorded.gate() is None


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
        self.program = root / "ragon/bin/ragon"
        self.program.parent.mkdir(parents=True)
        self.program.write_text("program")
        self.key = root / "ragon/build-key"
        self.key.write_text(program_key() + "\n")
        self.register()

    def register(
        self,
        names: tuple[str, ...] = CONTRACTS,
        options: str = "",
        *,
        interpreter: Path | None = None,
    ) -> None:
        python = (interpreter or Path(sys.executable)).as_posix()
        # The name it is called by when the machine has none: such a case stops before CTest (needs_ctest).
        cmake = Path(shutil.which("cmake") or "cmake").as_posix()
        (self.build / "server/CTestTestfile.cmake").write_text(
            "\n".join(
                # The engine registers its contracts through CMake's env, which starts Python as a child.
                f'add_test({name} "{cmake}" -E env RAGON_SERVE_BIN=server '
                f'"{python}" -B -m pytest -q -s {options} -p no:cacheprovider '
                f'"{self.engine.as_posix()}/tests/server/{name}.py")'
                for name in names
            )
        )
        (self.build / "registered.json").write_text(
            json.dumps({"tests": [{"name": name} for name in names]})
        )

    def run(self) -> list[str]:
        return hand_run.run(self.engine, self.build, self.records, self.program)

    def gate(self) -> str | None:
        """The workflow's own check of what the last run left, whatever that run itself decided about it."""
        product = HandRun(self.build.parent / "product", self.engine, hand_run.ROOT)
        shutil.copytree(self.build / "attempt" / self.commit, product.folder, dirs_exist_ok=True)
        return product.gate()


# More than CTest's default limit of 1,024 bytes stands in the output.
CONTRACT = (
    "import os\nimport socket\nfrom pathlib import Path\nimport pytest\n\n"
    "@pytest.mark.parametrize('text', ['<a> \"b\" & c', 'short test summary info'])\n"
    "def test_reply(text):\n    pass\n\n"
    "def test_contract():\n    print('x' * 2048, Path.home(), socket.gethostname())\n"
)
# A hand run is CTest's, and each of its contracts starts through `cmake -E env` (Build.register).
LACKING: Final = [tool for tool in ("ctest", "cmake") if shutil.which(tool) is None]
needs_ctest = pytest.mark.skipif(LACKING, reason="not installed: " + ", ".join(LACKING))


@needs_ctest
def test_a_complete_hand_run_becomes_the_record(
    tmp_path: Path, monkeypatch: pytest.MonkeyPatch, capsys: pytest.CaptureFixture[str]
) -> None:
    built = Build(tmp_path, CONTRACT)
    monkeypatch.setenv("PYTEST_ADDOPTS", "-k reply")  # must not narrow the run
    monkeypatch.setenv("PYTEST_PLUGINS", "no_such_plugin")  # must not reach it either
    assert built.run() == []
    folder = built.records / built.commit
    record = json.loads((folder / "record.json").read_text())
    assert record["ctest_exit"] == 0
    assert (record["ragon_build_key"], record["ragon_sha256"]) == (program_key(), PROGRAM)
    assert record["server_sha256"] == SERVER
    results = (folder / "results.xml").read_text()
    runs = json.loads((folder / "pytest.json").read_text())
    names = ['test_reply[<a> "b" & c]', "test_reply[short test summary info]", "test_contract"]
    assert sorted(runs, key=lambda run: run["test"]) == [
        pytest_run(name, names) for name in sorted(CONTRACTS)
    ]
    assert "x" * 2048 in results
    assert str(Path.home()) not in results and socket.gethostname() not in results
    assert built.gate() is None
    command = [
        "check",
        str(built.records),
        built.commit,
        str(built.engine),
        "--build",
        str(built.build),
    ]
    assert hand_run.main(command) == 0
    server = built.build / "server/ragon-serve"
    server.write_text("another")
    another = hashlib.sha256(b"another").hexdigest()
    assert hand_run.main(command) == 1
    assert f"has SHA-256 {another}, not {SERVER}" in capsys.readouterr().out
    server.unlink()
    assert hand_run.main(command) == 1
    assert "the server of the run cannot be compared" in capsys.readouterr().out
    # A proven record is never replaced by another run.
    assert "exists already" in built.run()[0]
    assert (folder / "results.xml").read_text() == results


@needs_ctest
@pytest.mark.parametrize(
    ("line", "error"),
    [
        (
            "    pytest.skip('case')\n",
            "tiny_chat: tests/server/tiny_chat.py::test_contract skipped in call",
        ),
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
def test_a_listed_case_that_passes_is_refused(tmp_path: Path) -> None:
    """Refuse a pass too: the bug is gone, so the mark and the entry have to go."""
    built = Build(tmp_path, ONE_CASE)
    file = built.engine / "tests/server/tiny_http.py"
    file.write_text(file.read_text().replace("assert False", "pass"))
    git(built.engine, "commit", "-qam", "repaired")
    built.commit = git(built.engine, "rev-parse", "HEAD")
    (built.build / "commit").write_text(built.commit)
    assert "tiny_http: failed" in built.run()
    assert not built.records.exists()


@needs_ctest
def test_a_hand_run_of_half_the_cases_is_refused(tmp_path: Path) -> None:
    """Narrower discovery reports neither a skip nor a deselection."""
    built = Build(tmp_path, CONTRACT)
    built.register(options="-o python_functions=test_reply")
    problems = built.run()
    assert sorted(problems[:-1]) == [
        f"{name}: no pass of tests/server/{name}.py::test_contract"
        + (f", {KNOWN}" if name == "tiny_http" else "")
        for name in sorted(CONTRACTS)
    ]
    assert not built.records.exists()


# What a contract's file or its registration can hold, with what a hand run then says of tiny_chat. CTest calls
# every one of them passed.
ONE_CASE = (
    "import os\nimport subprocess\nimport sys\nimport pytest\n\ndef test_first():\n    pass\n\n"
)
OVERRIDE = 'set_tests_properties(tiny_chat PROPERTIES ENVIRONMENT "PYTEST_ADDOPTS=-q")'
ODD: dict[str, tuple[str, str, str, str | None]] = {
    "xpass": (
        "@pytest.mark.xfail(reason='gap')\ndef test_last():\n    pass\n",
        "",
        "",
        "tests/server/tiny_chat.py::test_last xpass in call",
    ),
    "xfail": (
        "@pytest.mark.xfail(reason='gap')\ndef test_last():\n    assert False\n",
        "",
        "",
        "tests/server/tiny_chat.py::test_last xfail: gap in call",
    ),
    "deselected": (
        "def test_last():\n    pass\n",
        "-k first",
        "",
        "tests/server/tiny_chat.py::test_last deselected in collection",
    ),
    "an exit in a case": (
        "def test_last():\n    os._exit(0)\n",
        "",
        "",
        "its pytest did not finish",
    ),
    "the case twice": (
        "",
        '--keep-duplicates "ENGINE/tests/server/tiny_chat.py"',
        "",
        "passed, but not one of its cases: tests/server/tiny_chat.py::test_first",
    ),
    "the plugin switched off": (
        "",
        "-p no:hand_run_cases",
        "",
        "0 pytest processes recorded, not 1",
    ),
    "options of the contract's own": ("", "", OVERRIDE, "0 pytest processes recorded, not 1"),
    "a cut output": (
        "def test_last():\n    print('a' * 10_005_000)\n",
        "",
        "",
        "truncated CTest output",
    ),
    "a pytest in a case": (
        "def test_last():\n"
        "    subprocess.run([sys.executable, '-B', '-m', 'pytest', __file__, '-k', 'first'], check=True)\n",
        "",
        "",
        "pytest processes that no contract registers",
    ),
    "two workers": (
        "def test_last():\n    pass\n",
        "-n 2",
        "",
        "2 pytest processes that no contract registers",
    ),
    "a subtest": (
        "def test_last(subtests):\n    with subtests.test('part'):\n        pass\n",
        "",
        "",
        None,
    ),
}


def leaves_out_a_case(folder: Path, conftest: str) -> None:
    """A hand run and the workflow's check both miss the case that the engine's own `conftest` takes out."""
    built = Build(folder, CONTRACT)
    (built.engine / "tests/server/conftest.py").write_text(
        "import pytest\n\n"
        "def cut(items):\n"
        "    out = [item for item in items if item.name == 'test_contract']\n"
        "    items[:] = [item for item in items if item not in out]\n"
        "    return out\n\n" + conftest
    )
    git(built.engine, "add", ".")
    git(built.engine, "commit", "-qm", "conftest")
    built.commit = git(built.engine, "rev-parse", "HEAD")
    (built.build / "commit").write_text(built.commit)
    problems, gate = "\n".join(built.run()), built.gate()
    record = json.loads((built.build / "attempt" / built.commit / "record.json").read_text())
    assert record["ctest_exit"] == 0
    for name in CONTRACTS:
        error = f"{name}: tests/server/{name}.py::test_contract deselected in collection"
        assert error in problems and gate and error in gate
    assert not built.records.exists()
    listed = hand_run.source_cases(built.engine, built.commit)
    assert all(f"tests/server/{name}.py::test_contract" in listed[name] for name in CONTRACTS)


# A conftest.py that registers its selector last of all, so that its wrapper is the first to see the list.
LATE_SELECTOR = """class Selector:
    def __init__(self, config):
        self.config = config

    @pytest.hookimpl(hookwrapper=True, tryfirst=True)
    def pytest_collection_modifyitems(self, items):
        dropped = cut(items)
        {told}
        yield


@pytest.hookimpl(trylast=True)
def pytest_configure(config):
    config.pluginmanager.register(Selector(config))
"""


@needs_ctest
def test_a_case_that_the_engines_own_conftest_leaves_out_is_missed(tmp_path: Path) -> None:
    """The listing reads that conftest.py too, so it must not lose the case with the run."""
    leaves_out_a_case(
        tmp_path,
        "def pytest_collection_modifyitems(config, items):\n"
        "    config.hook.pytest_deselected(items=cut(items))\n",
    )


@needs_ctest
@pytest.mark.parametrize(
    "hook",
    [
        "def pytest_collection_modifyitems(items):\n    cut(items)\n",
        "@pytest.hookimpl(trylast=True)\n"
        "def pytest_collection_modifyitems(items):\n    cut(items)\n",
        "@pytest.hookimpl(hookwrapper=True, tryfirst=True)\n"
        "def pytest_collection_modifyitems(items):\n    cut(items)\n    yield\n",
        "@pytest.hookimpl(trylast=True)\n"
        "def pytest_collection_finish(session):\n    cut(session.items)\n",
        LATE_SELECTOR.format(told=""),
        LATE_SELECTOR.format(told="self.config.hook.pytest_deselected(items=dropped)"),
    ],
    ids=["plain", "trylast", "outer wrapper", "after collection", "late plugin", "late and told"],
)
def test_a_case_that_the_engines_own_conftest_drops_silently_is_missed(
    tmp_path: Path, hook: str
) -> None:
    """Pytest leaves it to the conftest.py to say what it dropped; one that forgets loses the case all the same."""
    leaves_out_a_case(tmp_path, hook)


@needs_ctest
@pytest.mark.parametrize("name", ODD)
def test_only_what_pytest_ran_and_passed_counts(tmp_path: Path, name: str) -> None:
    more, options, registration, error = ODD[name]
    built = Build(tmp_path, ONE_CASE)
    chat = built.engine / "tests/server/tiny_chat.py"
    if more:
        chat.write_text(ONE_CASE + more)
        git(built.engine, "commit", "-qam", name)
        built.commit = git(built.engine, "rev-parse", "HEAD")
        (built.build / "commit").write_text(built.commit)
    tests = built.build / "server/CTestTestfile.cmake"
    options = options.replace("ENGINE", built.engine.as_posix())
    lines = tests.read_text().replace(f'"{chat.as_posix()}"', f'{options} "{chat.as_posix()}"')
    tests.write_text(f"{lines}\n{registration}\n")
    problems = built.run()
    record = json.loads((built.build / "attempt" / built.commit / "record.json").read_text())
    assert record["ctest_exit"] == 0
    gate = built.gate()
    if error is None:
        assert problems == [] and gate is None
    else:
        assert error in "\n".join(problems)
        assert gate and error in gate
        assert not built.records.exists()


@needs_ctest
@pytest.mark.parametrize("entry", ["run", "check"])
@pytest.mark.parametrize(
    "other", ["tiny_sessions", "same name elsewhere", "another engine", "the build"]
)
def test_a_contract_that_ran_another_file_is_refused(
    tmp_path: Path, entry: str, other: str
) -> None:
    """The other file has as many cases with the same names, so only the file tells them apart.

    With another contract's file the two commands are the same, and so are the processes recorded for each.
    """
    built = Build(tmp_path, CONTRACT)
    file = {
        "tiny_sessions": built.engine / "tests/server/tiny_sessions.py",
        "same name elsewhere": built.engine / "tests/other/tiny_kv_pool.py",
        "another engine": tmp_path / "other/tests/server/tiny_kv_pool.py",
        # From CTest's directory this file has the name that the engine's own has from the engine's root.
        "the build": built.build / "server/tests/server/tiny_kv_pool.py",
    }[other]
    file.parent.mkdir(parents=True, exist_ok=True)
    file.write_text(CONTRACT)
    tests = built.build / "server/CTestTestfile.cmake"
    own = f"{built.engine.as_posix()}/tests/server/tiny_kv_pool.py"
    assert own in tests.read_text()
    tests.write_text(tests.read_text().replace(own, file.as_posix()))
    problems = built.run()
    output = "\n".join(problems) if entry == "run" else built.gate()
    if other == "tiny_sessions":
        error = "2 pytest processes recorded, not 1\n"
    else:
        error = "no pass of tests/server/tiny_kv_pool.py::test_"
    assert output and f"tiny_kv_pool: {error}" in output
    assert str(tmp_path) not in (built.build / "attempt" / built.commit / "pytest.json").read_text()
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
        f'{again}\nset_tests_properties(tiny_kv_pool PROPERTIES WORKING_DIRECTORY "{tests.parent.as_posix()}")\n'
    )
    tests.write_text(tests.read_text() + "\nsubdirs(more)\n")
    problems = built.run()
    folder = built.build / "attempt" / built.commit
    results = ET.parse(folder / "results.xml").getroot()
    assert len(results.findall("testcase")) == len(CONTRACTS) + 1
    # Both processes are in the record, and each passed every case.
    runs = [
        run
        for run in json.loads((folder / "pytest.json").read_text())
        if run["test"] == "tiny_kv_pool"
    ]
    assert len(runs) == 2 and runs[0] == runs[1]
    assert {outcome for *_, outcome in runs[0]["reports"]} == {"passed"}
    output = "\n".join(problems) if entry == "run" else built.gate()
    assert output and "more than once in the results: tiny_kv_pool\n" in output
    assert not built.records.exists()


@needs_ctest
@pytest.mark.parametrize("entry", ["run", "check"])
@pytest.mark.parametrize("case", ["a heading in the output", "another working directory"])
def test_a_true_pass_is_accepted_whatever_it_prints_and_wherever_it_runs(
    tmp_path: Path, entry: str, case: str
) -> None:
    heading = (
        "    print('\\n=== short test summary info ===\\n1 failed in 0.01s\\nend of diagnostic')\n"
    )
    built = Build(tmp_path, CONTRACT + (heading if case == "a heading in the output" else ""))
    if case == "another working directory":
        with (built.build / "server/CTestTestfile.cmake").open("a") as tests:
            tests.write(
                f'\nset_tests_properties(tiny_chat PROPERTIES WORKING_DIRECTORY "{built.engine.as_posix()}")\n'
            )
    problems = built.run()
    output = "\n".join(problems) if entry == "run" else built.gate()
    assert not output, output


@needs_ctest
def test_the_contracts_get_the_program_of_the_command_line(
    tmp_path: Path, monkeypatch: pytest.MonkeyPatch
) -> None:
    """The caller's own RAGON_BIN is not what the record names."""
    monkeypatch.setenv("RAGON_BIN", "another")
    program = str((tmp_path / "ragon/bin/ragon").resolve())
    built = Build(
        tmp_path,
        f"import os\n\ndef test_program():\n    assert os.environ['RAGON_BIN'] == {program!r}\n",
    )
    assert built.run() == []


def test_a_hand_run_without_the_program_does_not_start(tmp_path: Path) -> None:
    built = Build(tmp_path, CONTRACT)
    built.program.unlink()
    assert "name the built ragon program" in built.run()[0]
    assert not (built.build / "attempt").exists() and not built.records.exists()


@pytest.mark.parametrize(
    ("key", "error"),
    [(None, "has no build-key"), ("064c6b8c737f-000000000000", "stale: the ragon")],
)
def test_a_hand_run_with_another_program_does_not_start(
    tmp_path: Path, key: str | None, error: str
) -> None:
    built = Build(tmp_path, CONTRACT)
    if key is None:
        built.key.unlink()
    else:
        built.key.write_text(key)
    assert error in built.run()[0]
    assert not (built.build / "attempt").exists() and not built.records.exists()


@needs_ctest
def test_hand_run_refuses_contract_python_without_pytest_before_running(tmp_path: Path) -> None:
    built = Build(tmp_path, CONTRACT)
    interpreter_dir = tmp_path / "contract-python"
    venv.EnvBuilder().create(interpreter_dir)
    interpreter = interpreter_dir / ("Scripts/python.exe" if os.name == "nt" else "bin/python")
    built.register(interpreter=interpreter)
    inventory = subprocess.check_output(
        ["ctest", "--show-only=json-v1"], cwd=built.build / "server"
    )
    (built.build / "registered.json").write_bytes(inventory)

    problems = built.run()

    assert not (built.build / "attempt").exists(), problems
    assert not built.records.exists()
    assert any("pytest" in problem for problem in problems), problems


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


def test_listing_the_engines_cases_stops_at_the_checkout(tmp_path: Path) -> None:
    engine = tmp_path / "engine"
    commit = engine_with(engine, FOUR_CASES)
    # pytest reads a conftest.py above its test files only up to its boundary, the same one
    # below which it lists folders: this one is read only when the boundary is above the engine.
    read_above = tmp_path / "read-above"
    (tmp_path / "conftest.py").write_text(
        f"import pathlib\npathlib.Path({str(read_above)!r}).touch()\n"
    )

    cases = hand_run.source_cases(engine, commit)

    assert sorted(cases["tiny_chat"]) == [f"tests/server/tiny_chat.py::{case}" for case in CASES]
    assert not read_above.exists(), "pytest went above the engine checkout"


def test_the_cases_are_skipped_in_a_tree_that_is_no_git_checkout(
    monkeypatch: pytest.MonkeyPatch, tmp_path: Path, tmp_path_factory: pytest.TempPathFactory
) -> None:
    """Bug #3456: in a `git archive` export every case ended with git's exit 128."""
    for name in PROGRAM_SOURCE:
        (tmp_path / name).mkdir()
    monkeypatch.setitem(globals(), "ROOT", tmp_path)
    monkeypatch.setenv("GIT_CEILING_DIRECTORIES", str(tmp_path.parent))
    with pytest.raises(pytest.skip.Exception, match="not a git checkout"):
        next(copied_program_source(tmp_path_factory))
