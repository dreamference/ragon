"""The coverage check of a change: which files it measures, what counts as a drop, and a real run."""

import os
import shutil
import subprocess
import sys
from pathlib import Path

import pytest

ROOT = Path(__file__).resolve().parents[1]
SCRIPT = ROOT / "scripts/coverage_change.py"

SOURCE = """def grade(points):
    if points > 50:
        return "pass"
    return "fail"
"""
TESTS = """from dreamference.accounts.grade import grade


def test_pass():
    assert grade(51) == "pass"


def test_fail():
    assert grade(50) == "fail"
"""


@pytest.fixture(name="change")
def _change(monkeypatch):
    monkeypatch.syspath_prepend(str(ROOT / "scripts"))
    # The script's own `coverage` is scripts/coverage.py; pytest may run under the real package.
    names = ("coverage", "coverage_change")
    kept = {name: sys.modules.pop(name) for name in names if name in sys.modules}
    import coverage_change

    yield coverage_change
    # Not by monkeypatch: its undo would put scripts/coverage.py back in place of the package.
    for name in names:
        sys.modules.pop(name, None)
    sys.modules.update(kept)


def record(covered, missing, arcs=(), missing_arcs=()):
    """One file of a coverage JSON report."""
    return {
        "executed_lines": covered,
        "missing_lines": missing,
        "executed_branches": [list(arc) for arc in arcs],
        "missing_branches": [list(arc) for arc in missing_arcs],
    }


def tally(change, base, head, lines):
    """Compare one file on both sides."""
    result = change.Tally()
    change.compare_file(result, "f.py", base, head, lines)
    return result


def test_a_line_that_moved_and_lost_its_test_is_a_drop(change):
    lines = change.line_map("a\nb\nc\n", "new\na\nb\nc\n")
    result = tally(change, record([1, 2, 3], []), record([1, 2, 3], [4]), lines)
    assert result.lost == ["f.py:4"]
    assert result.dropped


def test_a_branch_that_lost_its_test_is_a_drop_although_every_line_is_covered(change):
    same = {1: 1, 2: 2, 3: 3}
    base = record([1, 2, 3], [], [(1, 2), (1, 3), (3, -1)])
    head = record([1, 2, 3], [], [(1, 2), (3, -1)], [(1, 3)])
    assert tally(change, base, head, same).lost == ["f.py:1"]


def test_deleting_covered_code_is_no_drop(change):
    lines = change.line_map("a\nb\nc\nd\n", "a\nd\n")
    result = tally(change, record([1, 2, 3], [4]), record([1], [2]), lines)
    assert (result.base, result.head) == ([3, 4], [1, 2])
    assert not result.dropped


@pytest.mark.parametrize(
    ("covered", "missing", "dropped"),
    [([1, 2, 5, 6], [3, 4], False), ([1, 2, 5], [3, 4, 6], False), ([1, 2], [3, 4, 5, 6], True)],
)
def test_added_code_drops_the_number_only_when_covered_less_than_the_rest(
    change, covered, missing, dropped
):
    lines = {1: 1, 2: 2, 3: 3, 4: 4}
    result = tally(change, record([1, 2], [3, 4]), record(covered, missing), lines)
    assert result.dropped is dropped


@pytest.mark.parametrize(
    ("head", "dropped"), [(record([1], [2, 3]), False), (record([], [1]), True)]
)
def test_a_new_file_is_a_drop_only_when_no_test_reaches_it(change, head, dropped):
    assert tally(change, None, head, {}).dropped is dropped


def test_a_test_finds_its_source_by_import_and_a_script_by_name(change):
    source = change.mention("dreamference/accounts/grade.py")
    assert source.search("import dreamference.accounts.grade as g")
    assert source.search("from dreamference.accounts import (\n    other,\n    grade,\n)")
    assert not source.search("import dreamference.accounts.grades")
    assert not source.search("import dreamference.accounts.grade.inner")
    assert change.mention("scripts/tool.py").search('ROOT / "scripts" / "tool.py"')


def test_a_changed_test_brings_in_its_source_and_that_source_its_other_tests(change, tmp_path):
    trees = {"base": tmp_path, "head": tmp_path}
    files = {
        "dreamference/__init__.py": "",
        "dreamference/a.py": "",
        "tests/test_changed.py": "from dreamference import a",
        "tests/test_other.py": "import dreamference.a",
        "tests/test_unrelated.py": "import dreamference.b",
    }
    for name, text in files.items():
        (tmp_path / name).parent.mkdir(exist_ok=True)
        (tmp_path / name).write_text(text, encoding="utf-8")
    changed = change.Change("tests/test_changed.py", "tests/test_changed.py")
    scope, tests, left_out = change.select([changed], trees)
    assert [item.name for item in scope] == ["dreamference/a.py"]
    assert tests == ["tests/test_changed.py", "tests/test_other.py"]
    assert left_out == 0


def test_the_scripts_own_coverage_module_does_not_outlive_its_test():
    # The tests above imported it; under it, "is the package there" would always be yes.
    left = sys.modules.get("coverage")
    assert left is None or Path(left.__file__) != ROOT / "scripts/coverage.py"


def test_only_the_functions_with_a_changed_line_are_mutated(change):
    text = "def a():\n    return 1\n\n\nclass C:\n    def b(self):\n        return 2\n"
    assert change.changed_functions(text, {1, 2, 3, 4, 5, 6}) == {"xǁCǁb"}
    assert change.changed_functions(text, {1, 3, 4, 5, 6, 7}) == {"x_a"}


def test_a_lower_share_of_killed_mutants_warns_and_an_unmeasured_side_does_not(change):
    lower = {"base": [9, 10], "head": [8, 10]}
    summary, warnings = change.render({}, {"py:accounts": lower}, [])
    assert "mutation score dropped" in summary
    assert "9/10 (90.0%25) before, 8/10 (80.0%25) now" in warnings[0]
    assert not change.render({}, {"py:accounts": {"head": [0, 10]}}, [])[1]


def test_a_path_cannot_write_its_own_workflow_command(change):
    assert "\n" not in change.warning("a\n::error::b%0Ac")
    assert "%250A" in change.warning("a%0Ac")


def commit(repo, message, files):
    """Commit files, or their removal, in a scratch repository."""
    for name, text in files.items():
        path = repo / name
        path.parent.mkdir(parents=True, exist_ok=True)
        path.write_text(text, encoding="utf-8")
    subprocess.run(["git", "add", "-A"], cwd=repo, check=True)
    subprocess.run(["git", "commit", "-qm", message], cwd=repo, check=True)


def compare_last_commit(repo):
    """Run the check on the last commit as the workflow does."""
    page = repo.parent / "summary.md"
    page.unlink(missing_ok=True)
    result = subprocess.run(
        [sys.executable, str(SCRIPT), "--base", "HEAD^1", "--head", "HEAD", "--budget", "50"],
        cwd=repo,
        env=os.environ | {"GITHUB_STEP_SUMMARY": str(page)},
        capture_output=True,
        text=True,
        check=False,
    )
    assert result.returncode == 0, result.stderr
    return result.stdout, page.read_text(encoding="utf-8")


def test_only_the_change_that_lowers_coverage_warns(tmp_path, monkeypatch):
    # Asked of the Python that runs the check: here `coverage` may be scripts/coverage.py.
    package = [sys.executable, "-c", "import coverage; coverage.Coverage"]
    if subprocess.run(package, cwd=tmp_path, capture_output=True, check=False).returncode:
        pytest.skip("the coverage package measures the scratch repository")
    if shutil.which("git") is None:
        pytest.skip("needs git")
    for name in ("GIT_AUTHOR", "GIT_COMMITTER"):
        monkeypatch.setenv(f"{name}_NAME", "test")
        monkeypatch.setenv(f"{name}_EMAIL", "test@example.invalid")
    repo = tmp_path / "repo"
    repo.mkdir()
    subprocess.run(["git", "init", "-q"], cwd=repo, check=True)
    source, tests = "dreamference/accounts/grade.py", "tests/test_grade.py"
    commit(repo, "start", {source: SOURCE, tests: TESTS, "pyproject.toml": "", "x.rs": ""})

    # New code with its test: both sides are measured and nothing is said.
    added = "\n\ndef twice(points):\n    return points * 2\n"
    called = "\n\ndef test_twice():\n    assert twice(4) == 8\n"
    both = {
        source: SOURCE + added,
        tests: TESTS.replace("import grade", "import grade, twice") + called,
    }
    commit(repo, "with a test", both | {"x.rs": "// changed\n"})
    printed, page = compare_last_commit(repo)
    assert "::warning" not in printed
    assert "| py:accounts | 6/6 (100.0%) | 8/8 (100.0%) | 2/2 (100.0%) |" in page
    assert "| held |" in page
    assert "Not measured by this check: 1 changed Rust file(s)." in page

    # No source changes, one test goes.
    commit(repo, "without a test", {tests: both[tests].replace("def test_fail", "def fail")})
    printed, page = compare_last_commit(repo)
    assert "::warning title=Coverage of the changed code::py:accounts: coverage dropped" in printed
    assert "no longer covered: dreamference/accounts/grade.py:2" in printed
    assert "| coverage dropped |" in page
    listed = subprocess.run(
        ["git", "worktree", "list"], cwd=repo, check=True, capture_output=True, text=True
    )
    assert len(listed.stdout.splitlines()) == 1
