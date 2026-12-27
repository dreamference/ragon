"""What the workflows take from outside the repository's own trusted runs (security review).

Every action is pinned to a commit, with its tag in a comment, so a moved tag cannot change what
runs. The Mac preview's "Client binaries (another run)" step runs here with a stand-in `gh` that
answers from fixtures: a pull request's run, a fork's among them, can upload an artifact of the
same name, and the step must never bundle it.
"""

from __future__ import annotations

import ast
import json
import os
import re
import shutil
import stat
import subprocess
from collections import Counter
from pathlib import Path

import pytest
import yaml

ROOT = Path(__file__).resolve().parent.parent
WORKFLOWS = ROOT / ".github" / "workflows"
TARGET = "aarch64-apple-darwin"
REPO = "dreamference/ragon"
REPO_ID = 1


def workflow_files() -> list[Path]:
    """Every workflow GitHub runs: it reads both endings."""
    return sorted([*WORKFLOWS.glob("*.yml"), *WORKFLOWS.glob("*.yaml")])


def workflow_listings(source: str) -> Counter[str]:
    """How often `source` globs each YAML ending in a folder that leads to the workflows."""
    tree = ast.parse(source)
    workflow_names: set[str] = set()

    def leads_there(node: ast.AST) -> bool:
        return bool(re.search(r"workflows|\.github", ast.unparse(node), re.IGNORECASE)) or any(
            isinstance(part, ast.Name) and part.id in workflow_names for part in ast.walk(node)
        )

    assigned = [node for node in ast.walk(tree) if isinstance(node, ast.Assign)]
    found = True
    while found:  # a name may be bound from another such name
        found = False
        for node in assigned:
            names = {t.id for t in node.targets if isinstance(t, ast.Name)} - workflow_names
            if names and leads_there(node.value):
                workflow_names.update(names)
                found = True
    endings: Counter[str] = Counter()
    for node in ast.walk(tree):
        match node:
            case ast.Call(
                func=ast.Attribute(value=folder, attr="glob" | "rglob"),
                args=[ast.Constant(value=str(pattern)), *_],
            ) if pattern.endswith((".yml", ".yaml")) and leads_there(folder):
                endings[pattern.rpartition(".")[2]] += 1
    return endings


def one_sided_listings(tests: Path) -> list[str]:
    """The test files under `tests` that list the workflows' `.yml` files more than `.yaml`."""
    return [
        path.name
        for path in sorted(tests.rglob("test_*.py"))
        # Parsing every test file is slow: only one that writes the ending can be one-sided.
        if ".yml" in (text := path.read_text(encoding="utf-8"))
        and (endings := workflow_listings(text))["yml"] > endings["yaml"]
    ]


def test_no_test_that_lists_the_workflows_leaves_one_ending_out() -> None:
    """GitHub runs `.yml` and `.yaml`: a check that lists one of them passes over the other (#3961)."""
    assert one_sided_listings(Path(__file__).parent) == []


# `%s` keeps the ratchet above from reading these samples as listings of this file.
@pytest.mark.parametrize(
    ("source", "one_sided"),
    [
        ('(tmp_path / "fixtures").glob("*.%s")', False),
        ('FIXTURES = ROOT / "tests" / "data"\nFIXTURES.rglob("*.%s")', False),
        ('(ROOT / ".github" / "workflows").glob("*.%s")', True),
        ('WORKFLOWS.glob("*.%s")', True),
        ('folder = ROOT / ".github/workflows"\nsorted(folder.glob("*.%s"))', True),
        ('(ROOT / ".github").rglob("*.%s")', True),
    ],
)
def test_the_ending_check_reads_only_listings_of_the_workflows(
    tmp_path: Path, source: str, one_sided: bool
) -> None:
    """A test that lists other YAML files may name one ending (#4373)."""
    (tmp_path / "test_sample.py").write_text(source % "yml", encoding="utf-8")
    assert one_sided_listings(tmp_path) == (["test_sample.py"] if one_sided else [])


def test_every_action_is_pinned_to_a_commit_with_its_tag_in_a_comment() -> None:
    unpinned = []
    for path in workflow_files():
        for number, line in enumerate(path.read_text(encoding="utf-8").splitlines(), 1):
            match = re.match(r"\s*(?:-\s+)?uses:\s*(\S+)(.*)$", line)
            if not match or match.group(1).startswith("./"):
                continue
            if not re.fullmatch(r"[^@\s]+@[0-9a-f]{40}", match.group(1)) or not re.match(
                r"\s+#\s*\S", match.group(2)
            ):
                unpinned.append(f"{path.name}:{number}: {line.strip()}")
    assert unpinned == []


def privileged(workflow: dict[str, object], job: dict[str, object]) -> bool:
    """A job that can hold a signing identity, another secret, or a token that writes."""
    permissions = job.get("permissions", workflow.get("permissions"))
    if permissions is None or permissions == "write-all":
        return True
    if isinstance(permissions, dict) and "write" in permissions.values():
        return True
    text = yaml.safe_dump([workflow.get("env"), job])
    return bool(job.get("environment")) or bool(re.search(r"secrets\.(?!GITHUB_TOKEN\b)", text))


# What fetches from a package index or feed without a lock of what it fetches. `npm ci` installs
# what package-lock.json names by hash. apt-get is the runner image's own signed archive.
UNLOCKED = re.compile(
    r"\bnpm\s+(?:install|i|add|update|exec)\b|\bnpx\b(?![^\n]*--no-install)|\b(?:yarn|pnpm)\s+add\b"
    r"|\b(?:pipx|uvx|uv\s+(?:pip|tool|add))\b"
    r"|\b(?:brew|choco|winget|gem|go|cargo|dotnet\s+tool)\s+install\b|\bInstall-(?:Module|Package)\b"
)
PIP = re.compile(r"""\bpip3?(?:\.exe)?["']?\s+(?:install|download|wheel)\b""")
# Faults on file that this rule reaches: (workflow, job, command).
OWED = {
    # Tracker #3944: Homebrew has no lock; the engine's build has to leave the signing job.
    ("mac-engine.yml", "build", "brew install --quiet ninja"),
    (
        "mac-engine.yml",
        "build",
        'brew list --formula "$formula" > /dev/null 2>&1 || brew install --quiet "$formula"',
    ),
}


def locked(command: str) -> bool:
    if UNLOCKED.search(command):
        return False
    if not PIP.search(command):
        return True
    if re.search(r"\s-e\s", command):
        # The checkout itself and nothing else: nothing resolved, no build backend fetched.
        rest = PIP.split(command)[1].split()
        return sorted(rest) == ["--no-build-isolation", "--no-deps", "-e", "."]
    return "--require-hashes" in command


def commands(job: dict[str, object]) -> list[str]:
    """The lines of a job's run steps, a continued line joined, comments left out."""
    runs = "\n".join(str(step.get("run", "")) for step in job.get("steps", []))
    lines = re.sub(r"[\\`]\n\s*", " ", runs).splitlines()
    return [line.strip() for line in lines if not line.strip().startswith("#")]


def test_a_job_that_can_sign_or_write_installs_only_locked_packages() -> None:
    """Tracker #3903, #3902: package index code beside a signing identity can use it."""
    found = set()
    for path in workflow_files():
        workflow = yaml.safe_load(path.read_text(encoding="utf-8"))
        for name, job in workflow["jobs"].items():
            if privileged(workflow, job):
                found |= {(path.name, name, line) for line in commands(job) if not locked(line)}
    assert sorted(found - OWED) == []


@pytest.mark.parametrize("ending", ["yml", "yaml"])
@pytest.mark.parametrize(
    "check",
    [
        test_every_action_is_pinned_to_a_commit_with_its_tag_in_a_comment,
        test_a_job_that_can_sign_or_write_installs_only_locked_packages,
    ],
)
def test_the_checks_read_workflows_with_either_ending(
    tmp_path: Path, monkeypatch: pytest.MonkeyPatch, check, ending: str
) -> None:
    """Tracker #3903: GitHub runs .yml and .yaml alike, so a new signing job may be either."""
    (tmp_path / f"new-signing.{ending}").write_text(
        "jobs:\n"
        "  sign:\n"
        "    environment: release\n"
        "    steps:\n"
        "      - uses: actions/checkout@v4\n"
        "      - run: pip install cryptography\n",
        encoding="utf-8",
    )
    monkeypatch.setitem(globals(), "WORKFLOWS", tmp_path)
    with pytest.raises(AssertionError, match=f"new-signing.{ending}"):
        check()


def another_run_step() -> str:
    data = yaml.safe_load((WORKFLOWS / "mac-preview.yml").read_text(encoding="utf-8"))
    step = next(
        s
        for s in data["jobs"]["build"]["steps"]
        if s.get("name") == "Client binaries (another run)"
    )
    return step["run"].replace("${{ env.TARGET }}", TARGET)


def artifact(
    run: int, head_repository_id: int = REPO_ID, expired: bool = False
) -> dict[str, object]:
    return {
        "name": f"ragon-client-{TARGET}",
        "expired": expired,
        "workflow_run": {
            "id": run,
            "repository_id": REPO_ID,
            "head_repository_id": head_repository_id,
        },
    }


def run(run_id: int, event: str, head: str = REPO) -> dict[str, object]:
    return {
        "id": run_id,
        "event": event,
        "repository": {"full_name": REPO},
        "head_repository": {"full_name": head},
    }


def take(
    tmp_path: Path,
    client_run_id: str,
    artifacts: list[dict[str, object]],
    runs: list[dict[str, object]],
):
    """Runs the step with a `gh` that answers from the fixtures; returns the result and the run downloaded."""
    fixtures = tmp_path / "fixtures"
    fixtures.mkdir()
    (fixtures / "artifacts.json").write_text(json.dumps({"artifacts": artifacts}), encoding="utf-8")
    for item in runs:
        (fixtures / f"run-{item['id']}.json").write_text(json.dumps(item), encoding="utf-8")
    bin_dir = tmp_path / "bin"
    bin_dir.mkdir()
    gh = bin_dir / "gh"
    gh.write_text(
        "#!/bin/bash\n"
        f'fixtures="{fixtures}"\n'
        'if [[ "$1" == run && "$2" == download ]]; then echo "$3" > "$fixtures/downloaded"; exit 0; fi\n'
        'path="$2"; shift 2; [[ "$1" == --jq ]] || exit 2\n'
        'case "$path" in\n'
        '  */actions/artifacts\\?*) file="$fixtures/artifacts.json" ;;\n'
        '  */actions/runs/*) file="$fixtures/run-${path##*/}.json" ;;\n'
        "  *) exit 2 ;;\n"
        "esac\n"
        '[[ -f "$file" ]] || { echo "HTTP 404" >&2; exit 1; }\n'
        'jq -r "$2" "$file"\n',
        encoding="utf-8",
    )
    gh.chmod(gh.stat().st_mode | stat.S_IEXEC)
    env = {
        **os.environ,
        "PATH": f"{bin_dir}:{os.environ['PATH']}",
        "CLIENT_RUN_ID": client_run_id,
        "GITHUB_REPOSITORY": REPO,
        "GITHUB_SERVER_URL": "https://github.com",
    }
    result = subprocess.run(
        ["bash", "-e", "-c", another_run_step()],
        cwd=tmp_path,
        env=env,
        capture_output=True,
        text=True,
        timeout=30,
    )
    downloaded = fixtures / "downloaded"
    return result, downloaded.read_text(encoding="utf-8").strip() if downloaded.exists() else None


needs_jq = pytest.mark.skipif(shutil.which("jq") is None, reason="the stand-in gh filters with jq")


@needs_jq
def test_the_newest_artifact_of_a_fork_or_a_pull_request_is_passed_over_for_the_repositorys_own(
    tmp_path: Path,
) -> None:
    artifacts = [
        artifact(30, head_repository_id=99),
        artifact(20),
        artifact(15, expired=True),
        artifact(10),
    ]
    runs = [
        run(30, "pull_request", head="someone/ragon"),
        run(20, "pull_request"),
        run(10, "push"),
    ]
    result, downloaded = take(tmp_path, "", artifacts, runs)
    assert result.returncode == 0, result.stderr
    assert downloaded == "10"


@needs_jq
def test_with_only_untrusted_artifacts_it_packages_without_ragon(tmp_path: Path) -> None:
    artifacts = [artifact(30, head_repository_id=99), artifact(20)]
    runs = [run(30, "pull_request_target", head="someone/ragon"), run(20, "pull_request")]
    result, downloaded = take(tmp_path, "", artifacts, runs)
    assert result.returncode == 0, result.stderr
    assert downloaded is None
    assert "packaging without ragon" in result.stdout


@needs_jq
@pytest.mark.parametrize(
    "named",
    [
        run(40, "pull_request", head="someone/ragon"),
        run(40, "pull_request"),
        run(40, "push", head="someone/fork"),
    ],
)
def test_a_named_run_that_is_not_the_repositorys_own_is_refused(
    tmp_path: Path, named: dict[str, object]
) -> None:
    result, downloaded = take(tmp_path, "40", [], [named])
    assert result.returncode == 1
    assert downloaded is None
    assert "not bundled" in result.stdout


@needs_jq
def test_a_named_run_of_the_repository_is_taken_and_none_packages_without_ragon(
    tmp_path: Path,
) -> None:
    result, downloaded = take(tmp_path, "40", [], [run(40, "workflow_dispatch")])
    assert result.returncode == 0, result.stderr
    assert downloaded == "40"
    elsewhere = tmp_path / "none"
    elsewhere.mkdir()
    result, downloaded = take(elsewhere, "none", [], [])
    assert result.returncode == 0 and downloaded is None
