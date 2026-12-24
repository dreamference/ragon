"""Exercise the hosted engine gate's selection and revision steps with local Git history."""

import json
import os
import shutil
import subprocess
from fnmatch import fnmatchcase
from pathlib import Path

import pytest
import yaml

ROOT = Path(__file__).resolve().parents[1]
WORKFLOW = ".github/workflows/engine-ctest.yml"
WINDOWS = ".github/release-engine-windows.json"
MACOS = ".github/release-engine-macos.json"
SELECTOR = "scripts/required_ci_jobs.py"


def workflow() -> dict:
    return yaml.safe_load((ROOT / WORKFLOW).read_text())


def git(repo: Path, *args: str) -> str:
    return subprocess.check_output(
        ["git", "-c", "user.name=fixture", "-c", "user.email=fixture@example.invalid", *args],
        cwd=repo,
        text=True,
    ).strip()


def commit(repo: Path, path: str) -> str:
    file = repo / path
    file.parent.mkdir(parents=True, exist_ok=True)
    file.write_text("changed")
    git(repo, "add", path)
    git(repo, "commit", "-qm", "fixture")
    return git(repo, "rev-parse", "HEAD")


def step(script: str, directory: Path, **env: str) -> subprocess.CompletedProcess[str]:
    return subprocess.run(
        ["bash", "-eo", "pipefail", "-c", script],
        cwd=directory,
        env={**os.environ, **env},
        capture_output=True,
        text=True,
    )


def select(tmp_path: Path, event: str, base: str, head: str) -> str:
    """Run the selection in the checkout GitHub makes: a pull request's merge, or the head itself."""
    if event == "pull_request":
        git(tmp_path, "checkout", "-q", "--detach", base)
        git(tmp_path, "merge", "-q", "--no-ff", "-m", "merge", head)
    return selection(tmp_path, event, base, head)


def selection(tmp_path: Path, event: str, base: str, head: str) -> str:
    output = tmp_path / f"{event}-output"
    script = tmp_path / SELECTOR
    script.parent.mkdir(exist_ok=True)
    shutil.copy(ROOT / SELECTOR, script)
    selector = workflow()["jobs"]["select"]["steps"][-1]
    result = step(
        selector["run"],
        tmp_path,
        BASE_SHA=base,
        HEAD_SHA=head,
        GITHUB_EVENT_NAME=event,
        GITHUB_OUTPUT=str(output),
    )
    assert result.returncode == 0, result.stderr
    return output.read_text().strip()


def test_required_engine_check_receives_release_pushes_and_all_pull_requests() -> None:
    config = workflow()
    assert config[True]["pull_request"] is None
    assert config[True]["push"] == {"branches": ["main", "next/**"]}
    base = config["jobs"]["select"]["steps"][-1]["env"]["BASE_SHA"]
    assert "github.event.merge_group.base_sha" in base
    gate = config["jobs"]["engine-ctest"]
    assert gate["needs"] == "select"
    assert "needs.select.result != 'success'" in gate["if"]


@pytest.mark.parametrize(
    ("path", "expected"),
    [
        (WINDOWS, True),
        (MACOS, True),
        ("ragon-engine", True),
        ("dreamference/hardware/model_matrix_registry.py", True),
        (".gitmodules", True),
        (WORKFLOW, True),
        ("scripts/engine_host_ctest.sh", True),
        ("scripts/engine_ctest_classes", True),
        ("scripts/engine_ctest_classes.py", True),
        (SELECTOR, True),
        ("docs/example.md", False),
    ],
)
@pytest.mark.parametrize("event", ["push", "pull_request", "merge_group"])
def test_selector_uses_changed_paths(tmp_path: Path, path: str, expected: bool, event: str) -> None:
    git(tmp_path, "init", "-q")
    base = commit(tmp_path, "base")
    head = commit(tmp_path, path)
    assert select(tmp_path, event, base, head) == f"run={str(expected).lower()}"


def test_pin_then_docs_push_reports_only_the_cumulative_pr_check(tmp_path: Path) -> None:
    git(tmp_path, "init", "-q")
    base = commit(tmp_path, "base")
    previous = commit(tmp_path, WINDOWS)
    head = commit(tmp_path, "docs/example.md")

    # Both events would report the same check name for this head if a feature push were enabled.
    checks = {"pull_request": select(tmp_path, "pull_request", base, head)}
    push = workflow()[True]["push"] or {}
    if any(fnmatchcase("feature/pin-update", pattern) for pattern in push.get("branches", ["**"])):
        checks["push"] = select(tmp_path, "push", previous, head)
    assert checks == {"pull_request": "run=true"}


@pytest.mark.parametrize("event", ["push", "pull_request", "merge_group", "workflow_dispatch"])
@pytest.mark.parametrize("base", ["", "missing-base", "0" * 40])
def test_unavailable_diff_runs_engine_tests(tmp_path: Path, event: str, base: str) -> None:
    git(tmp_path, "init", "-q")
    head = commit(tmp_path, "docs/example.md")  # For a pull request: not a merge.
    assert selection(tmp_path, event, base, head) == "run=true"


def test_selector_failure_fails_the_required_check(tmp_path: Path) -> None:
    jobs = workflow()["jobs"]
    selector = jobs["select"]["steps"][-1]
    selection = step(
        selector["run"],
        tmp_path,
        GITHUB_EVENT_NAME="workflow_dispatch",
        BASE_SHA="",
        HEAD_SHA="",
        GITHUB_OUTPUT=str(tmp_path),  # A directory cannot receive the step output.
    )
    assert selection.returncode != 0

    gate = jobs["engine-ctest"]
    assert gate["if"] == (
        "${{ !cancelled() && (needs.select.result != 'success' || "
        "needs.select.outputs.run != 'false') }}"
    )
    guard = gate["steps"][0]
    assert guard["if"] == (
        "${{ needs.select.result != 'success' || needs.select.outputs.run != 'true' }}"
    )
    rejection = step(guard["run"], tmp_path)
    assert rejection.returncode != 0
    assert "::error::" in rejection.stdout and "selection" in rejection.stdout


def test_each_distinct_pin_runs_once_and_unknown_platform_revisions_fail(tmp_path: Path) -> None:
    remote = tmp_path / "origin"
    remote.mkdir()
    git(remote, "init", "-q")
    first = commit(remote, "source")
    second = commit(remote, "windows")
    third = commit(remote, "macos")
    engine = tmp_path / "ragon-engine"
    git(tmp_path, "clone", "-q", str(remote), str(engine))
    git(engine, "checkout", "-q", "--detach", first)
    registry = tmp_path / "dreamference/hardware/model_matrix_registry.py"
    registry.parent.mkdir(parents=True)
    for package in (registry.parent, registry.parent.parent):
        (package / "__init__.py").touch()
    registry.write_text(f"QWEN38_RAGON_ENGINE_COMMIT = '{second}'\n")
    (tmp_path / ".github").mkdir()
    for path, revision in [(WINDOWS, second), (MACOS, third)]:
        (tmp_path / path).write_text(json.dumps({"engine_commit": revision}))
    runner = tmp_path / "scripts/engine_host_ctest.sh"
    runner.parent.mkdir()
    runner.write_text('git -C "$1" rev-parse HEAD >> "$RUNNER_TEMP/tested"\n')

    steps = workflow()["jobs"]["engine-ctest"]["steps"]
    resolve = next(s["run"] for s in steps if s.get("id") == "revisions")
    run_suite = next(
        s["run"] for s in steps if s.get("name") == "Build and run the pinned host tests"
    )
    for script in [resolve, run_suite]:
        result = step(script, tmp_path, RUNNER_TEMP=str(tmp_path), PYTHONPATH=str(tmp_path))
        assert result.returncode == 0, result.stderr
        revisions = tmp_path / "engine-revisions"  # the runner is Linux: no CR at a line's end
        revisions.write_text(revisions.read_text(), newline="\n")
    assert (tmp_path / "tested").read_text().splitlines() == [first, second, third]

    git(engine, "checkout", "-q", "--detach", first)
    for path in (WINDOWS, MACOS):
        pin = tmp_path / path
        original = pin.read_text()
        pin.write_text(json.dumps({"engine_commit": "f" * 40}))
        result = step(resolve, tmp_path, RUNNER_TEMP=str(tmp_path), PYTHONPATH=str(tmp_path))
        assert result.returncode != 0
        assert "f" * 40 in result.stderr
        pin.write_text(original)
