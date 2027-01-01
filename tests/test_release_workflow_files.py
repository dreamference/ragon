"""The release's first job compares the commit's workflow files with the default branch's (bug #1661).

GitHub refuses to create a release on a commit whose workflow files differ, which showed only in the
last job. This runs the release workflow's own step (its bash, extracted from release.yml) with the
real script in a real clone.
"""

import os
import subprocess
from pathlib import Path

import pytest
import yaml

ROOT = Path(__file__).resolve().parent.parent
STEP = "Check that the workflow files equal the default branch's"
SCRIPT = "scripts/release_workflow_files.py"


def _step() -> dict:
    workflow = yaml.safe_load((ROOT / ".github/workflows/release.yml").read_text())
    steps = workflow["jobs"]["validate"]["steps"]
    found = [step for step in steps if step.get("name") == STEP]
    assert found, "validate does not compare the workflow files"
    return found[0]


def _git(cwd: Path, *args: str) -> None:
    # Fixed identity: the test's home has no git configuration.
    who = ["-c", "user.name=t", "-c", "user.email=t@example.invalid"]
    subprocess.run(["git", *who, *args], cwd=cwd, check=True, capture_output=True)


def _write(repo: Path, name: str, text: str) -> None:
    path = repo / name
    path.parent.mkdir(parents=True, exist_ok=True)
    path.write_text(text)


@pytest.fixture
def cut(tmp_path: Path) -> Path:
    """A clone on a release branch cut from the default branch, with the real script in it."""
    origin = tmp_path / "origin"
    origin.mkdir()
    _git(origin, "init", "-q", "-b", "main")
    _write(origin, ".github/workflows/release.yml", "name: Release\n")
    _write(origin, ".github/workflows/docs.yml", "name: Docs\n")
    _write(origin, SCRIPT, (ROOT / SCRIPT).read_text() if (ROOT / SCRIPT).is_file() else "")
    _git(origin, "add", "-A")
    _git(origin, "commit", "-q", "-m", "base")
    clone = tmp_path / "clone"
    _git(tmp_path, "clone", "-q", str(origin), str(clone))
    _git(clone, "checkout", "-q", "-b", "release/0.9.12")
    return clone


def _commit(repo: Path, name: str, text: str) -> None:
    _write(repo, name, text)
    _git(repo, "add", "-A")
    _git(repo, "commit", "-q", "-m", "change")


def _run(repo: Path, mode: str, branch: str = "main") -> subprocess.CompletedProcess:
    env = {**os.environ, "DEFAULT_BRANCH": branch, "MODE": mode}
    return subprocess.run(
        ["bash", "-e", "-c", _step()["run"]], cwd=repo, env=env, capture_output=True, text=True
    )


def test_a_differing_workflow_file_stops_the_release_when_live(cut: Path) -> None:
    _commit(cut, ".github/workflows/release.yml", "name: Release 2\n")
    result = _run(cut, "live")
    assert result.returncode == 1, result.stdout + result.stderr
    assert result.stdout.startswith(
        "::error::1 workflow files differ from origin/main: release.yml."
    )
    assert "403" in result.stdout


@pytest.mark.parametrize("mode", ["shadow", "", "LIVE", "true"])
def test_anything_but_live_only_warns(cut: Path, mode: str) -> None:
    _commit(cut, ".github/workflows/release.yml", "name: Release 2\n")
    result = _run(cut, mode)
    assert result.returncode == 0, result.stdout + result.stderr
    assert result.stdout.startswith("::warning::1 workflow files differ")
    assert "live would have stopped it" in result.stdout


def test_off_compares_nothing(cut: Path) -> None:
    _commit(cut, ".github/workflows/release.yml", "name: Release 2\n")
    result = _run(cut, "off")
    assert result.returncode == 0
    assert "::" not in result.stdout


def test_a_change_elsewhere_is_no_difference(cut: Path) -> None:
    _commit(cut, "setup.py", "version = 2\n")
    result = _run(cut, "live")
    assert result.returncode == 0, result.stdout + result.stderr
    assert "equal origin/main's" in result.stdout


@pytest.mark.parametrize("side", ["cut", "default branch"])
def test_a_file_only_one_side_has_is_a_difference(cut: Path, side: str) -> None:
    repo = cut if side == "cut" else cut.parent / "origin"
    _commit(repo, ".github/workflows/new.yml", "name: New\n")
    _git(cut, "fetch", "-q", "origin")
    result = _run(cut, "live")
    assert result.returncode == 1, result.stdout + result.stderr
    assert "origin/main: new.yml." in result.stdout


def test_a_default_branch_git_does_not_know_stops_a_live_run(cut: Path) -> None:
    result = _run(cut, "live", branch="nowhere")
    assert result.returncode == 1, result.stdout + result.stderr
    assert "could not be compared with origin/nowhere" in result.stdout


def test_the_step_is_shadow_by_default_and_runs_before_every_build() -> None:
    workflow = yaml.safe_load((ROOT / ".github/workflows/release.yml").read_text())
    step = _step()
    assert step["env"] == {
        "DEFAULT_BRANCH": "${{ github.event.repository.default_branch }}",
        "MODE": "${{ vars.RELEASE_WORKFLOW_CHECK || 'shadow' }}",
    }
    checkout = next(
        s for s in workflow["jobs"]["validate"]["steps"] if "checkout" in s.get("uses", "")
    )
    assert checkout["with"]["fetch-depth"] == 0, "the comparison needs the default branch"
    assert "validate" in workflow["jobs"]["build"]["needs"]


@pytest.mark.xfail(
    strict=True, reason="bug #6886: container jobs omit the development release line"
)
@pytest.mark.parametrize(
    ("workflow", "event"),
    [
        ("google-service-container.yml", "push"),
        ("searxng-docker.yml", "push"),
        ("searxng-docker.yml", "pull_request"),
    ],
)
def test_container_checks_cover_every_release_branch(workflow, event):
    data = yaml.safe_load((ROOT / ".github" / "workflows" / workflow).read_text())
    assert data[True][event]["branches"] == ["main", "next/**"]
