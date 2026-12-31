"""Real end-to-end CLI tests for `ragon-admin night every`, `autofill` and `archive` (tracker #47).

Covers audit row 158 and `b-night-08` without mocking `NightShiftAutomations`,
`NightShiftAutofill`, `NightShiftArchive` or `subprocess.run`:
- `ragon-admin night every add|list|drop` (including `--days` and shorthand) writes real
  `automation.toml` and `ragon.toml` files that parse cleanly in Rust `AutomationStore`,
  and rejects broken keys in either TOML file when the Rust probe is enabled;
- `ragon-admin night autofill --dry-run` (and real queueing) over a real scratch git
  repository with a `TODO:` item, an unchecked spec item and a real failing pytest test;
- `ragon-admin night archive` moving old finished runs, attempt logs and morning reports
  into `night/archive/`, warning on collisions and refusing while `runner.lock` is held.

For Rust coverage, build `cargo build --manifest-path ragon-rs/automations/Cargo.toml
--example night_cli_probe` and set `RAGON_NIGHT_CLI_PROBE` to the absolute binary path.
With `RAGON_RELEASE_GATE=1`, a missing probe fails the Rust cases.
"""

from __future__ import annotations

import json
import os
import shutil
import subprocess
import sys
import tomllib
from datetime import datetime, timedelta
from pathlib import Path
from typing import Any, Final

import pytest
from conftest import write_python_standin

from dreamference.cli.dreamference_cli_controller import DreamferenceCLIController
from dreamference.night_shift import (
    NightShiftAutofill,
    NightShiftQueue,
)

GH_STANDIN_BODY: Final[str] = """\
import json
import os
from pathlib import Path
import sys

args = sys.argv[1:]
cwd = Path.cwd().resolve()
expected = Path(os.environ["TEST_SCRATCH_REPO"]).resolve()
if cwd != expected or not (cwd / ".git").is_dir():
    sys.stderr.write(f"gh must run inside scratch git repo {expected}, got {cwd}\\n")
    sys.exit(2)
if args[:2] == ["run", "list"]:
    print(json.dumps([{"databaseId": 101, "workflowName": "CI", "event": "push"}]))
    sys.exit(0)
if args[:2] == ["run", "view"] and "--log-failed" in args:
    print(Path(os.environ["TEST_PYTEST_LOG"]).read_text(encoding="utf-8"))
    sys.exit(0)
if args[:2] == ["issue", "list"]:
    print("[]")
    sys.exit(0)
sys.stderr.write(f"unexpected gh invocation: {args!r}\\n")
sys.exit(2)
"""

RAGON_ADD_STANDIN_BODY: Final[str] = """\
import json
import os
from pathlib import Path
import sys

args = sys.argv[1:]
if args[:2] != ["night", "add"]:
    sys.stderr.write(f"unexpected ragon args: {args!r}\\n")
    sys.exit(2)
cwd = Path.cwd().resolve()
expected = Path(os.environ["TEST_SCRATCH_REPO"]).resolve()
if cwd != expected or not (cwd / ".git").is_dir():
    sys.stderr.write(f"ragon night add expected git repo {expected}, got {cwd}\\n")
    sys.exit(1)
rest = args[2:]
test_cmd = None
if rest[:1] == ["--test"]:
    test_cmd = rest[1]
    rest = rest[2:]
task_text = rest[0]
tasks_dir = Path(os.environ["CODEX_HOME"]) / "night" / "tasks"
tasks_dir.mkdir(parents=True, exist_ok=True)
seq = len(list(tasks_dir.glob("*.json"))) + 1
task_id = f"20261222-010{seq}-a0{seq}"
record = {
    "id": task_id,
    "repo": str(cwd),
    "task": task_text,
    "test": test_cmd,
    "status": "queued",
    "branch": f"night/{task_id}",
}
(tasks_dir / f"{task_id}.json").write_text(json.dumps(record), encoding="utf-8")
print(f"Queued {task_id}")
"""


@pytest.fixture(scope="module")
def rust_automation_probe(tmp_path_factory: pytest.TempPathFactory) -> Path:
    binary = os.environ.get("RAGON_NIGHT_CLI_PROBE")
    if binary:
        probe = Path(binary)
        if probe.is_absolute() and probe.is_file():
            staged = tmp_path_factory.mktemp("night-cli-probe") / probe.name
            shutil.copy2(probe, staged)
            return staged
    message = "RAGON_NIGHT_CLI_PROBE must point to the built night_cli_probe example"
    if os.environ.get("RAGON_RELEASE_GATE") == "1":
        pytest.fail(message)
    pytest.skip(message)


@pytest.mark.skipif(sys.platform != "linux", reason="Night Shift automations run on Linux")
@pytest.mark.parametrize("release_gate", [False, True], ids=["optional", "required"])
@pytest.mark.parametrize("missing_file", [False, True], ids=["unset", "missing-file"])
def test_rust_probe_requirement(tmp_path: Path, release_gate: bool, missing_file: bool) -> None:
    env = os.environ.copy()
    env.pop("RAGON_RELEASE_GATE", None)
    env.pop("RAGON_NIGHT_CLI_PROBE", None)
    if release_gate:
        env["RAGON_RELEASE_GATE"] = "1"
    if missing_file:
        env["RAGON_NIGHT_CLI_PROBE"] = str(tmp_path / "night_cli_probe")
    target = (
        f"{Path(__file__).resolve()}::"
        "test_rust_automation_store_fails_on_broken_keys_in_automation_or_sidecar_toml"
    )
    result = subprocess.run(
        [sys.executable, "-m", "pytest", "-q", "-rs", "-p", "no:cacheprovider", target],
        env=env,
        capture_output=True,
        text=True,
        check=False,
    )
    output = result.stdout + result.stderr
    assert "RAGON_NIGHT_CLI_PROBE must point to the built night_cli_probe example" in output
    if release_gate:
        assert result.returncode == pytest.ExitCode.TESTS_FAILED, output
        assert "1 error" in output, output
    else:
        assert result.returncode == pytest.ExitCode.OK, output
        assert "1 skipped" in output, output


def _run_cli(argv: list[str]) -> int:
    with pytest.raises(SystemExit) as exited:
        DreamferenceCLIController.run_cli(argv)
    return int(exited.value.code)


def _run_probe(probe_bin: Path, codex_home: Path, *ids: str) -> subprocess.CompletedProcess[str]:
    return subprocess.run(
        [str(probe_bin), str(codex_home), *ids],
        capture_output=True,
        text=True,
        check=False,
    )


def _assert_rust_loaded_templates(
    rust_payload: dict[str, Any],
    repo: Path,
    days_item: dict[str, Any],
    every_item: dict[str, Any],
) -> None:
    assert sorted(rust_payload["listed_ids"]) == sorted([days_item["id"], every_item["id"]])
    rust_days = rust_payload["loaded"][days_item["id"]]
    assert rust_days["file"]["kind"] == "cron"
    assert rust_days["file"]["status"] == "ACTIVE"
    assert rust_days["file"]["prompt"] == "Run slow regression checks"
    assert rust_days["file"]["cwds"] == [str(repo)]
    assert "BYDAY=MO,TH" in rust_days["file"]["rrule"]
    assert rust_days["sidecar"]["kind"] == "night"
    assert rust_days["sidecar"]["role"] == "template"
    assert rust_days["sidecar"]["node"] == "node-alpha"
    assert rust_days["sidecar"]["test"] == "pytest tests/ -q"
    assert rust_days["sidecar"]["best_of"] == 2

    rust_every = rust_payload["loaded"][every_item["id"]]
    assert "INTERVAL=3" in rust_every["file"]["rrule"]
    assert rust_every["sidecar"]["anchor"] == every_item["anchor"]


@pytest.mark.skipif(sys.platform != "linux", reason="Night Shift automations run on Linux")
@pytest.mark.parametrize("use_rust", [False, True], ids=["python", "rust"])
def test_night_every_cli_add_list_drop_round_trips_through_rust_automation_store(
    tmp_path: Path,
    monkeypatch: pytest.MonkeyPatch,
    capsys: pytest.CaptureFixture[str],
    use_rust: bool,
    request: pytest.FixtureRequest,
) -> None:
    rust_probe: Path | None = request.getfixturevalue("rust_automation_probe") if use_rust else None
    codex_home = tmp_path / "ragon-home"
    repo = tmp_path / "project"
    repo.mkdir()
    monkeypatch.setenv("CODEX_HOME", str(codex_home))
    monkeypatch.setenv("RAGON_AUTOMATIONS_NODE", "node-alpha")
    monkeypatch.chdir(repo)

    # Audit row 158: `--days 3` is rejected by real NightShiftAutomations (requires weekdays).
    assert _run_cli(["night", "every", "add", "--days", "3", "--", "Invalid", "days"]) == 1
    assert "mon, tue, wed, thu, fri, sat, sun" in capsys.readouterr().out.lower()
    assert not (codex_home / "automations").exists()

    assert (
        _run_cli(
            [
                "night",
                "every",
                "add",
                "--days",
                "mon,thu",
                "--test",
                "pytest tests/ -q",
                "--best-of",
                "2",
                "--",
                "Run",
                "slow",
                "regression",
                "checks",
            ]
        )
        == 0
    )
    assert "Repeating task r" in capsys.readouterr().out

    # Shorthand `night every --every 3 ...` inserts `add` and writes an anchor date in ragon.toml.
    assert _run_cli(["night", "every", "--every", "3", "--", "Sweep", "stale", "artifacts"]) == 0
    capsys.readouterr()

    assert _run_cli(["night", "every", "list"]) == 0
    listed_lines = capsys.readouterr().out.strip().splitlines()
    assert len(listed_lines) == 2
    items = {entry["task"]: entry for entry in (json.loads(line) for line in listed_lines)}
    days_item, every_item = items["Run slow regression checks"], items["Sweep stale artifacts"]
    assert (days_item["cadence"], days_item["days"], days_item["best_of"]) == (
        "days",
        ["mon", "thu"],
        2,
    )
    assert (every_item["cadence"], every_item["every"]) == ("every", 3)
    assert isinstance(every_item.get("anchor"), str)

    auto_toml = codex_home / "automations" / days_item["id"] / "automation.toml"
    sidecar_toml = codex_home / "ragon-automations" / days_item["id"] / "ragon.toml"
    assert "BYDAY=MO,TH" in tomllib.loads(auto_toml.read_text(encoding="utf-8"))["rrule"]
    assert tomllib.loads(sidecar_toml.read_text(encoding="utf-8"))["best_of"] == 2

    if rust_probe:
        probe = _run_probe(rust_probe, codex_home, days_item["id"], every_item["id"])
        assert probe.returncode == 0, probe.stderr
        _assert_rust_loaded_templates(json.loads(probe.stdout), repo, days_item, every_item)

    assert _run_cli(["night", "every", "drop", days_item["id"]]) == 0
    assert "dropped" in capsys.readouterr().out
    assert _run_cli(["night", "every", "drop", days_item["id"]]) == 1
    capsys.readouterr()

    assert _run_cli(["night", "every", "list"]) == 0
    remaining = [json.loads(line)["id"] for line in capsys.readouterr().out.splitlines()]
    assert remaining == [every_item["id"]]
    assert not auto_toml.exists()
    assert not sidecar_toml.exists()
    if rust_probe:
        after_drop = _run_probe(rust_probe, codex_home)
        assert after_drop.returncode == 0, after_drop.stderr
        assert json.loads(after_drop.stdout)["listed_ids"] == [every_item["id"]]


@pytest.mark.skipif(sys.platform != "linux", reason="Night Shift automations run on Linux")
def test_rust_automation_store_fails_on_broken_keys_in_automation_or_sidecar_toml(
    tmp_path: Path,
    monkeypatch: pytest.MonkeyPatch,
    capsys: pytest.CaptureFixture[str],
    rust_automation_probe: Path,
) -> None:
    codex_home = tmp_path / "ragon-home"
    repo = tmp_path / "project"
    repo.mkdir()
    monkeypatch.setenv("CODEX_HOME", str(codex_home))
    monkeypatch.chdir(repo)

    assert (
        _run_cli(
            [
                "night",
                "every",
                "add",
                "--weekly",
                "wed",
                "--test",
                "pytest -q",
                "--best-of",
                "2",
                "--",
                "Check",
                "toml",
                "keys",
            ]
        )
        == 0
    )
    capsys.readouterr()
    assert _run_cli(["night", "every", "list"]) == 0
    template_id = json.loads(capsys.readouterr().out.strip())["id"]

    auto_toml = codex_home / "automations" / template_id / "automation.toml"
    sidecar_toml = codex_home / "ragon-automations" / template_id / "ragon.toml"
    clean_auto = auto_toml.read_text(encoding="utf-8")
    clean_sidecar = sidecar_toml.read_text(encoding="utf-8")
    assert _run_probe(rust_automation_probe, codex_home, template_id).returncode == 0

    mutations = [
        (auto_toml, clean_auto.replace("rrule =", "rrule_broken =", 1), "rrule"),
        (auto_toml, clean_auto.replace("cwds =", "cwd =", 1), "unknown automation.toml keys"),
        (sidecar_toml, clean_sidecar.replace("best_of = 2", "best_of = 0", 1), "best_of"),
        (
            sidecar_toml,
            clean_sidecar.replace("best_of =", "best_of_broken =", 1),
            "unparsed or mismatched ragon.toml keys",
        ),
    ]
    for target_path, mutated_text, expected_err in mutations:
        assert mutated_text != (clean_auto if target_path == auto_toml else clean_sidecar)
        target_path.write_text(mutated_text, encoding="utf-8")
        failed = _run_probe(rust_automation_probe, codex_home, template_id)
        assert failed.returncode != 0, f"expected failure for {expected_err}"
        assert expected_err in failed.stderr
        auto_toml.write_text(clean_auto, encoding="utf-8")
        sidecar_toml.write_text(clean_sidecar, encoding="utf-8")


def _init_scratch_git_repo_with_findings(tmp_path: Path) -> tuple[Path, Path]:
    repo = tmp_path / "scratch-repo"
    (repo / "specs").mkdir(parents=True)
    (repo / "tests").mkdir(parents=True)
    (repo / "specs" / "ROADMAP.md").write_text(
        "# Night Shift Spec\n\n"
        "A mid-line mention of TODO: inside prose is never an actionable item.\n"
        "- [x] Completed item stays ignored\n"
        "- [ ] Tighten sandbox policy.json rules\n"
        "TODO: surface night shift queue age in status output\n"
        "- [ ] Validate night shift report links before writing\n",
        encoding="utf-8",
    )
    (repo / "tests" / "test_calc.py").write_text(
        "def test_zero() -> None:\n"
        "    assert 0 == 0\n\n"
        "def test_total_with_tax() -> None:\n"
        "    assert 10 + 2 == 13\n",
        encoding="utf-8",
    )

    git_env = {
        **os.environ,
        "GIT_AUTHOR_NAME": "test",
        "GIT_AUTHOR_EMAIL": "test@example.invalid",
        "GIT_COMMITTER_NAME": "test",
        "GIT_COMMITTER_EMAIL": "test@example.invalid",
    }
    subprocess.run(["git", "init", "-q"], cwd=repo, env=git_env, check=True)
    subprocess.run(["git", "add", "."], cwd=repo, env=git_env, check=True)
    subprocess.run(["git", "commit", "-q", "-m", "seed"], cwd=repo, env=git_env, check=True)

    pytest_run = subprocess.run(
        [
            sys.executable,
            "-m",
            "pytest",
            "tests/test_calc.py",
            "-q",
            "--tb=short",
            "-p",
            "no:cacheprovider",
        ],
        cwd=repo,
        capture_output=True,
        text=True,
        check=False,
    )
    assert pytest_run.returncode != 0
    assert "FAILED tests/test_calc.py::test_total_with_tax" in pytest_run.stdout
    log_path = tmp_path / "ci-failed.log"
    log_path.write_text(pytest_run.stdout, encoding="utf-8")
    return repo, log_path


@pytest.mark.xfail(
    sys.platform == "win32",
    strict=True,
    raises=AssertionError,
    reason="bug #5123: the fixture expects the Unix interpreter spelling",
)
def test_night_autofill_cli_dry_run_and_fill_on_scratch_git_repo_with_todo_and_failing_test(
    tmp_path: Path,
    monkeypatch: pytest.MonkeyPatch,
    capsys: pytest.CaptureFixture[str],
) -> None:
    repo, log_path = _init_scratch_git_repo_with_findings(tmp_path)
    codex_home = tmp_path / "ragon-home"
    bin_dir = tmp_path / "bin"
    write_python_standin(bin_dir, "gh", GH_STANDIN_BODY)
    write_python_standin(bin_dir, "systemctl", "import sys\nsys.exit(0)\n")
    ragon_bin = write_python_standin(bin_dir, "ragon", RAGON_ADD_STANDIN_BODY)

    config_path = tmp_path / "dreamference.toml"
    escaped_repo = str(repo).replace("\\", "\\\\")
    config_path.write_text(
        f'[night]\nautofill = true\nautofill_max = 5\nautofill_repo = "{escaped_repo}"\n',
        encoding="utf-8",
    )

    monkeypatch.setenv("CODEX_HOME", str(codex_home))
    monkeypatch.setenv("DREAMFERENCE_CONFIG_PATH", str(config_path))
    monkeypatch.setenv("RAGON_NIGHT_RAGON_BIN", str(ragon_bin))
    monkeypatch.setenv("TEST_SCRATCH_REPO", str(repo))
    monkeypatch.setenv("TEST_PYTEST_LOG", str(log_path))
    monkeypatch.setenv("PATH", f"{bin_dir}{os.pathsep}{os.environ.get('PATH', '')}")
    monkeypatch.setattr(NightShiftAutofill, "qa_dir", tmp_path / "isolated-qa")

    assert _run_cli(["night", "autofill", "--dry-run"]) == 0
    dry_lines = capsys.readouterr().out.strip().splitlines()
    assert dry_lines == [
        "🌙 skipped (security-sensitive): open item in ROADMAP.md: Tighten sandbox policy.json rules",
        "🌙 Autofill would queue [ci] failing CI test tests/test_calc.py::test_total_with_tax",
        "🌙 Autofill would queue [spec] open item in ROADMAP.md: surface night shift queue age in status output",
        "🌙 Autofill would queue [spec] open item in ROADMAP.md: Validate night shift report links before writing",
    ]
    night_dir = codex_home / "night"
    assert NightShiftQueue.tasks(night_dir) == []
    assert not (night_dir / "autofill.json").exists()

    assert _run_cli(["night", "autofill", "--max", "2"]) == 0
    queued_out = capsys.readouterr().out.strip().splitlines()
    assert queued_out == [
        "🌙 skipped (security-sensitive): open item in ROADMAP.md: Tighten sandbox policy.json rules",
        "🌙 Autofill queued [ci] failing CI test tests/test_calc.py::test_total_with_tax",
        "🌙 Autofill queued [spec] open item in ROADMAP.md: surface night shift queue age in status output",
    ]
    queued_tasks = NightShiftQueue.tasks(night_dir)
    assert len(queued_tasks) == 2
    assert {t["test"] for t in queued_tasks} == {
        "python3 -m pytest tests/test_calc.py::test_total_with_tax -q",
        "python3 -m pytest tests/ -q",
    }
    assert len(json.loads((night_dir / "autofill.json").read_text(encoding="utf-8"))) == 2

    # Subsequent dry-run deduplicates the two queued tasks and lists only the third item.
    assert _run_cli(["night", "autofill", "--dry-run"]) == 0
    next_dry = capsys.readouterr().out.strip().splitlines()
    assert next_dry == [
        "🌙 skipped (security-sensitive): open item in ROADMAP.md: Tighten sandbox policy.json rules",
        "🌙 Autofill would queue [spec] open item in ROADMAP.md: Validate night shift report links before writing",
    ]


def _seed_task(night_dir: Path, task_id: str, status: str, finished: datetime) -> Path:
    path = night_dir / "tasks" / f"{task_id}.json"
    path.parent.mkdir(parents=True, exist_ok=True)
    record: dict[str, Any] = {
        "id": task_id,
        "repo": "/w/project",
        "task": f"task {task_id}",
        "status": status,
        "branch": f"night/{task_id}",
        "history": [{"at": finished.isoformat(timespec="seconds"), "status": status}],
    }
    path.write_text(json.dumps(record), encoding="utf-8")
    return path


def _touch_aged(path: Path, content: str, when: datetime) -> None:
    path.parent.mkdir(parents=True, exist_ok=True)
    path.write_text(content, encoding="utf-8")
    os.utime(path, (when.timestamp(), when.timestamp()))


def test_night_archive_cli_moves_aged_runs_logs_and_reports_and_respects_locks(
    tmp_path: Path,
    monkeypatch: pytest.MonkeyPatch,
    capsys: pytest.CaptureFixture[str],
) -> None:
    codex_home = tmp_path / "ragon-home"
    night_dir = codex_home / "night"
    monkeypatch.setenv("CODEX_HOME", str(codex_home))

    now = datetime.now().astimezone()
    old = now - timedelta(weeks=6)
    recent = now - timedelta(days=3)

    _seed_task(night_dir, "20250110-0100-abc", "done", old)
    _seed_task(night_dir, "20250108-0100-ccc", "failed", old)
    _seed_task(night_dir, "20250105-0100-aaa", "queued", old)
    _seed_task(night_dir, "20261219-0100-def", "done", recent)

    _touch_aged(night_dir / "logs" / "20250110-0100-abc.jsonl", "run log", now)
    _touch_aged(night_dir / "logs" / "20250110-0100-abc-a1.last.txt", "attempt 1", now)
    _touch_aged(night_dir / "logs" / "20261219-0100-def.jsonl", "recent log", old)
    _touch_aged(night_dir / "reports" / "2025-01-10.md", "# Old report", old)
    _touch_aged(night_dir / "reports" / "2026-12-19.md", "# Recent report", recent)
    _touch_aged(night_dir / "archive" / "tasks" / "20250108-0100-ccc.json", "existing", old)

    with NightShiftQueue.runner_lock(night_dir, holder="a Night Shift run") as held:
        assert held is True
        assert _run_cli(["night", "archive", "--weeks", "4"]) == 1
    assert "A Night Shift run is working through the queue" in capsys.readouterr().out
    assert (night_dir / "tasks" / "20250110-0100-abc.json").is_file()

    assert _run_cli(["night", "archive", "--weeks", "4"]) == 0
    out = capsys.readouterr().out
    assert "Moved 1 finished runs older than 4 weeks, 2 log files and 1 reports" in out
    assert "1 files stayed: the archive already holds a file of the same name" in out

    archive_dir = night_dir / "archive"
    assert (archive_dir / "tasks" / "20250110-0100-abc.json").is_file()
    assert (archive_dir / "logs" / "20250110-0100-abc.jsonl").is_file()
    assert (archive_dir / "logs" / "20250110-0100-abc-a1.last.txt").is_file()
    assert (archive_dir / "reports" / "2025-01-10.md").is_file()
    assert (archive_dir / "tasks" / "20250108-0100-ccc.json").read_text(encoding="utf-8") == (
        "existing"
    )
    assert (night_dir / "tasks" / "20250105-0100-aaa.json").is_file()
    assert (night_dir / "tasks" / "20261219-0100-def.json").is_file()
    assert not (archive_dir / "reports" / "2026-12-19.md").exists()
