"""Guard for tests that are expected to fail because their bug is still open (docs/dev/testing.md).

Every expected-to-fail mark that names a bug has its line in ``tests/known_bugs.txt`` and every line
has its mark. Also the outcome rules of ``scripts/known_bugs_rust.py``, with stand-in cargo output.
"""

import importlib.util
import os
import subprocess
import sys
from pathlib import Path
from types import ModuleType
from typing import Final

import pytest

REPO: Final[Path] = Path(__file__).resolve().parents[1]


def _script(name: str) -> ModuleType:
    spec = importlib.util.spec_from_file_location(name, REPO / f"scripts/{name}.py")
    script = importlib.util.module_from_spec(spec)
    sys.modules[name] = script  # known_bugs imports the runner by this name
    spec.loader.exec_module(script)
    return script


runner = _script("known_bugs_rust")
known_bugs = _script("known_bugs")
LIST: Final[str] = known_bugs.LIST
differences = known_bugs.differences


def test_every_bug_mark_is_listed_and_every_line_has_its_mark() -> None:
    if not (REPO / ".git").exists():  # only git can say which files are Ragon's own
        pytest.skip("not a git checkout")
    assert (
        differences(known_bugs.repository_sources(), (REPO / LIST).read_text(encoding="utf-8"))
        == []
    )


def test_the_scan_of_the_repository_is_skipped_in_a_tree_that_is_no_git_checkout(
    monkeypatch: pytest.MonkeyPatch, tmp_path: Path
) -> None:
    """Bug #3456."""
    (tmp_path / "tests").mkdir()
    (tmp_path / LIST).write_text((REPO / LIST).read_text(encoding="utf-8"), encoding="utf-8")
    monkeypatch.setitem(globals(), "REPO", tmp_path)
    monkeypatch.setenv("GIT_CEILING_DIRECTORIES", str(tmp_path.parent))
    with pytest.raises(pytest.skip.Exception, match="not a git checkout"):
        test_every_bug_mark_is_listed_and_every_line_has_its_mark()


def test_the_list_is_merged_by_union() -> None:
    assert (
        f"{LIST} merge=union" in (REPO / ".gitattributes").read_text(encoding="utf-8").splitlines()
    )


# The samples below are strings, so the scan of this file does not take them for marks: Python is read
# from the syntax tree, and the Rust and TypeScript marks are assembled so that none starts a line here.
PY_SAMPLE: Final[str] = (
    'import pytest\n\n@pytest.mark.xfail(strict=True, reason="bug #7: KeyError: size")\ndef test_a():\n    pass\n'
    "\nclass TestB:\n"
    '    @pytest.mark.parametrize("x", [pytest.param(1, marks=pytest.mark.xfail(strict=True, reason="bug #8: no"))])\n'
    "    def test_b(self, x):\n        pass\n"
)
RS_SAMPLE: Final[str] = (
    "mod tests {\n    #[test]\n    "
    + '#[ignore = "bug #9"]'
    + "\n    async fn lost_reply() {}\n}\n"
)
TS_SAMPLE: Final[str] = (
    "test" + '.fails("bug #10: the reply is lost", async () => {});\n'
    "// bug #11\n  it" + ".failing('keeps the draft', () => {});\n"
)
SAMPLES: Final[dict[str, str]] = {
    "tests/a.py": PY_SAMPLE,
    "ragon-rs/b.rs": RS_SAMPLE,
    "desktop/c.test.ts": TS_SAMPLE,
}
SAMPLE_LIST: Final[str] = (
    "# header\n\n7 tests/a.py::test_a\n8 tests/a.py::TestB::test_b\n9 ragon-rs/b.rs::lost_reply\n"
    "10 desktop/c.test.ts::bug #10: the reply is lost\n11 desktop/c.test.ts::keeps the draft\n"
)


def test_each_mark_form_is_found() -> None:
    assert differences(SAMPLES, SAMPLE_LIST) == []


@pytest.mark.parametrize("number", ["7", "8", "9", "10", "11"])
def test_a_missing_line_is_an_error(number: str) -> None:
    shorter = "".join(
        line for line in SAMPLE_LIST.splitlines(True) if not line.startswith(f"{number} ")
    )
    [error] = differences(SAMPLES, shorter)
    assert error.startswith(f"missing in {LIST}: {number} ")


def test_a_stale_line_is_an_error() -> None:
    [error] = differences(SAMPLES, SAMPLE_LIST + "12 tests/a.py::test_gone\n")
    assert error.startswith("stale line")


def test_a_malformed_line_is_an_error() -> None:
    [error] = differences({}, "tests/a.py::test_a\n")
    assert "not '<issue number>" in error


@pytest.mark.parametrize(
    ("mark", "said"),
    [
        ('reason="bug #7: boom"', "strict=True"),
        ('strict=False, reason="bug #7: boom"', "strict=True"),
        ('strict=True, reason="bug #7"', 'reason="bug #N'),
        ('strict=True, reason="see bug #7"', 'reason="bug #N'),
    ],
)
def test_a_badly_written_python_mark_is_an_error(mark: str, said: str) -> None:
    source = f"import pytest\n\n@pytest.mark.xfail({mark})\ndef test_a():\n    pass\n"
    [error] = differences({"tests/a.py": source}, "")
    assert said in error


def test_a_named_python_xfail_reason_is_an_error() -> None:
    source = (
        'import pytest\n\nBUG_REASON = "bug #7: boom"\n'
        "@pytest.mark.xfail(strict=True, reason=BUG_REASON)\ndef test_a():\n    pass\n"
    )
    assert differences({"tests/a.py": source}, "") == [
        "tests/a.py:4: write the xfail reason as a string literal"
    ]


def test_a_python_mark_outside_a_test_decorator_is_an_error() -> None:
    source = 'import pytest\n\npytestmark = pytest.mark.xfail(strict=True, reason="bug #7: boom")\n'
    [error] = differences({"tests/a.py": source}, "")
    assert "decorators" in error


def test_marks_that_name_no_bug_are_left_alone() -> None:
    sources = {
        "tests/a.py": 'import pytest\n\n@pytest.mark.xfail(reason="no GPU here")\ndef test_a():\n    pass\n',
        "ragon-rs/b.rs": '#[ignore = "needs a browser"]\nfn b() {}\n// ignore = "bug #1" in a comment\n',
        "desktop/c.test.ts": "test" + '.fails("an inverted assertion", () => {});\n',
    }
    assert differences(sources, "") == []


def test_a_rust_bug_mark_written_another_way_is_an_error() -> None:
    [error] = differences({"ragon-rs/b.rs": "#[ignore = " + '"bug #9: lost"]\nfn b() {}\n'}, "")
    assert "write the mark as" in error


# `drop-stale`, on disposable repositories with the project's own merge rule.

PY_MARK: Final[str] = '@pytest.mark.xfail(strict=True, reason="bug #7: lost")\n'
FORMS: Final[dict[str, tuple[str, str, str]]] = {
    "tests/old.py": (PY_MARK, "def test_old():\n    pass\n", "7 tests/old.py::test_old\n"),
    "ragon-rs/old.rs": ("#[ignore" + ' = "bug #7"]\n', "fn old() {}\n", "7 ragon-rs/old.rs::old\n"),
    "desktop/old.test.ts": (
        "// bug #7\ntest" + ".fails",
        '("keeps it", () => {});\n',
        "7 desktop/old.test.ts::keeps it\n",
    ),
}
KEEP: Final[str] = "# header\n\n"
OTHER: Final[str] = "8 tests/other.py::test_other\n"
OTHER_MARKED: Final[str] = PY_MARK.replace("#7", "#8") + "def test_other():\n    pass\n"


class Checkout:
    """A disposable repository whose list is merged as in this one."""

    def __init__(self, root: Path) -> None:
        self.root = root
        self.git("init", "-q", "--template=", "--initial-branch=base")
        self.git("config", "user.name", "fixture")
        self.git("config", "user.email", "fixture@example.invalid")
        self.git("config", "core.autocrlf", "false")
        self.commit({".gitattributes": f"{LIST} merge=union\n"})

    def git(self, *args: str, code: int = 0) -> str:
        done = subprocess.run(["git", *args], cwd=self.root, capture_output=True, text=True)
        assert done.returncode == code, done.stderr
        return done.stdout

    def commit(self, files: dict[str, str]) -> None:
        for name, text in files.items():
            (self.root / name).parent.mkdir(parents=True, exist_ok=True)
            (self.root / name).write_bytes(text.encode())
        self.git("add", "-A")
        self.git("commit", "-q", "-m", "Step")

    def rows(self) -> str:
        return (self.root / LIST).read_bytes().decode()

    def drop_stale(self) -> subprocess.CompletedProcess[str]:
        script = [sys.executable, str(REPO / "scripts/known_bugs.py")]
        return subprocess.run(
            [*script, "drop-stale", "--repo", str(self.root)],
            capture_output=True,
            text=True,
            timeout=60,  # a named pipe has no end (#1696)
        )


@pytest.fixture
def merged(tmp_path: Path) -> Checkout:
    return Checkout(tmp_path)


@pytest.mark.parametrize("fix_first", [True, False])
@pytest.mark.parametrize("path", FORMS)
def test_a_row_that_a_merge_brought_back_is_dropped(
    merged: Checkout, path: str, fix_first: bool
) -> None:
    mark, test, row = FORMS[path]
    merged.commit({path: mark + test, LIST: KEEP + row})
    merged.git("switch", "-q", "-c", "fix")
    merged.commit(
        {path: test.replace("(", "test(", 1) if path.endswith(".ts") else test, LIST: KEEP}
    )
    merged.git("switch", "-q", "-c", "more", "base")
    merged.commit({"tests/other.py": OTHER_MARKED, LIST: KEEP + row + OTHER})
    onto, other = ("fix", "more") if fix_first else ("more", "fix")
    merged.git("switch", "-q", onto)
    merged.git("merge", "-q", "--no-commit", "--no-ff", other)
    assert row in merged.rows()

    done = merged.drop_stale()
    assert (done.returncode, merged.rows()) == (0, KEEP + OTHER), done.stderr
    assert done.stdout == f"dropped {row}"
    assert merged.drop_stale().stdout == ""


@pytest.mark.parametrize("path", FORMS)
def test_a_renewed_row_stays_while_its_test_has_the_mark(merged: Checkout, path: str) -> None:
    mark, test, row = FORMS[path]
    merged.commit({path: mark + test, LIST: KEEP + row})
    merged.git("switch", "-q", "-c", "line")
    merged.commit({path: test, LIST: KEEP})
    fix = merged.git("rev-parse", "HEAD").strip()
    merged.git("switch", "-q", "-c", "renewed", "base")
    merged.commit({"tests/other.py": OTHER_MARKED, LIST: KEEP + row + OTHER})
    merged.git("cherry-pick", fix)
    merged.commit({path: mark + test, LIST: KEEP + row + OTHER})
    merged.git("rebase", "-q", "line")
    before = merged.rows()
    assert row in before and OTHER in before

    done = merged.drop_stale()
    assert (done.returncode, done.stdout, merged.rows()) == (0, "", before), done.stderr


def test_a_renamed_test_loses_its_old_row_only(merged: Checkout) -> None:
    mark, test, row = FORMS["tests/old.py"]
    new = row.replace("test_old", "test_new")
    merged.commit(
        {"tests/old.py": mark + test.replace("test_old", "test_new"), LIST: KEEP + row + new}
    )
    assert merged.drop_stale().returncode == 0
    assert merged.rows() == KEEP + new


def test_dropping_never_adds_or_hides_a_mark_without_a_row(merged: Checkout) -> None:
    mark, test, row = FORMS["tests/old.py"]
    merged.commit({"tests/old.py": mark + test, "tests/other.py": OTHER_MARKED, LIST: OTHER})
    assert merged.drop_stale().returncode == 0
    assert merged.rows() == OTHER
    sources = known_bugs.repository_sources(merged.root)
    assert differences(sources, merged.rows()) == [f"missing in {LIST}: {row.strip()}"]


def test_the_other_lines_stay_byte_for_byte(merged: Checkout) -> None:
    kept = f"# é\r\n\n{OTHER}{OTHER}# end"
    text = kept.replace("# end", "9 tests/gone.py::test_gone\r\n# end")
    merged.commit({"tests/other.py": OTHER_MARKED, LIST: text})
    # A file that is not in the tree keeps no row alive.
    gone = PY_MARK.replace("#7", "#9") + "def test_gone():\n    pass\n"
    (merged.root / "tests/gone.py").write_text(gone, encoding="utf-8")
    assert merged.drop_stale().returncode == 0
    assert merged.rows() == kept


@pytest.mark.parametrize(
    ("files", "said"),
    [
        ({"tests/bad.py": "xfail = (\n"}, "cannot be parsed"),
        ({"tests/bad.py": PY_MARK.replace("strict=True, ", "") + "def test_a(): pass\n"}, "strict"),
        ({"ragon-rs/bad.rs": "#[ignore" + ' = "bug #7: lost"]\nfn a() {}\n'}, "write the mark as"),
        ({LIST: "7 tests/gone.py::test_gone\n<<<<<<< ours\n"}, "not '<issue number>"),
    ],
)
def test_a_tree_that_cannot_be_read_changes_nothing(
    merged: Checkout, files: dict[str, str], said: str
) -> None:
    merged.commit({LIST: "7 tests/gone.py::test_gone\n", **files})
    before = merged.rows()
    done = merged.drop_stale()
    assert (done.returncode, merged.rows()) == (known_bugs.UNREADABLE, before)
    assert said in done.stderr


def test_a_tracked_file_that_is_not_on_disk_changes_nothing(merged: Checkout) -> None:
    """A sparse checkout: the row's test has its mark in the commit (#1625)."""
    kept = "7 tests/test_kept.py::test_kept\n"
    files = {"tests/test_kept.py": PY_MARK + "def test_kept(): pass\n", "tests/test_other.py": ""}
    merged.commit({LIST: kept, **files})
    merged.git("sparse-checkout", "set", "--no-cone", "/*", "!/tests/test_kept.py")
    done = merged.drop_stale()
    assert (done.returncode, merged.rows()) == (known_bugs.UNREADABLE, kept)
    assert "tests/test_kept.py is in the index and not a readable file on disk" in done.stderr
    # A test that the merge deletes is gone from the index too, and so is its row.
    merged.git("sparse-checkout", "disable")
    merged.git("rm", "-q", "tests/test_kept.py")
    assert (merged.drop_stale().returncode, merged.rows()) == (0, "")


KEPT: Final[str] = "7 tests/test_kept.py::test_kept\n"
STALE: Final[str] = "7 tests/test_gone.py::test_gone\n"
ON_DISK: Final = (
    "file",
    "missing",
    "sparse",
    "folder",
    "link",
    "dangling link",
    pytest.param(
        "pipe", marks=pytest.mark.skipif(not hasattr(os, "mkfifo"), reason="no named pipes here")
    ),
)


def put(checkout: Checkout, name: str, how: str) -> None:
    """Make the committed file ``name`` what ``how`` says on disk; the index stays as it is."""
    file, elsewhere = checkout.root / name, checkout.root / "elsewhere"
    if how == "sparse":
        checkout.git("sparse-checkout", "set", "--no-cone", "/*", f"!/{name}")
    elif how != "file":
        if how == "link":
            elsewhere.write_bytes(file.read_bytes())
        file.unlink()
        if how == "folder":
            file.mkdir()
        elif how == "pipe":
            os.mkfifo(file)
        elif how.endswith("link"):
            file.symlink_to(elsewhere)


def on_disk(checkout: Checkout, name: str) -> tuple[bool, bool, bytes]:
    """What is there: a link, a folder, the content that a reader gets."""
    file = checkout.root / name
    return file.is_symlink(), file.is_dir(), file.read_bytes() if file.is_file() else b"-"


@pytest.mark.parametrize("how", ON_DISK)
@pytest.mark.parametrize("tracked", [True, False])
def test_the_index_decides_whether_there_is_a_list(
    merged: Checkout, tracked: bool, how: str
) -> None:
    """Every state of the list itself (#1625): the one with a row to drop is worked on, no other is touched."""
    merged.commit({LIST: KEPT + STALE, "tests/test_kept.py": PY_MARK + "def test_kept(): pass\n"})
    put(merged, LIST, how)
    if not tracked:
        merged.git("update-index", "--force-remove", "--", LIST)
    index, before = merged.git("ls-files", "-s"), on_disk(merged, LIST)
    done = merged.drop_stale()
    works = tracked and how == "file"
    assert done.returncode == (known_bugs.UNREADABLE if tracked and not works else 0)
    assert on_disk(merged, LIST) == ((False, False, KEPT.encode()) if works else before)
    assert done.stderr.startswith(f"{LIST} is unchanged: ") == (tracked and not works)
    assert (done.stdout, merged.git("ls-files", "-s")) == (f"dropped {STALE}" * works, index)


@pytest.mark.parametrize("how", ON_DISK)
@pytest.mark.parametrize("tracked", [True, False])
def test_the_index_decides_which_marks_count(merged: Checkout, tracked: bool, how: str) -> None:
    """Every state of a marked source (#1625): its row goes only when the commit would not have the source."""
    name = "tests/test_kept.py"
    merged.commit({LIST: KEPT, name: PY_MARK + "def test_kept(): pass\n"})
    put(merged, name, how)
    if not tracked:
        merged.git("update-index", "--force-remove", "--", name)
    done = merged.drop_stale()
    readable = how in ("file", "link")
    assert done.returncode == (0 if readable or not tracked else known_bugs.UNREADABLE)
    assert merged.rows() == (KEPT if tracked else "")
    said = f"{LIST} is unchanged: {name} is in the index and not a readable file on disk\n"
    assert done.stderr == ("" if readable or not tracked else said)


@pytest.mark.parametrize("end", ["\n", "\r\n", "\r"])
def test_a_mark_is_found_with_every_line_end(merged: Checkout, end: str) -> None:
    """The mark of a TypeScript test is on the line above it (#1694)."""
    marked, test, row = FORMS["desktop/old.test.ts"]
    merged.commit(
        {LIST: row, "desktop/old.test.ts": ("let a = 1;\n" + marked + test).replace("\n", end)}
    )
    assert (merged.drop_stale().returncode, merged.rows()) == (0, row)


def test_a_list_that_is_no_text_stays_as_it_is(merged: Checkout) -> None:
    merged.commit({LIST: KEPT})
    (merged.root / LIST).write_bytes(b"\xff" + KEPT.encode())
    done = merged.drop_stale()
    assert done.returncode == known_bugs.UNREADABLE and done.stderr.startswith(
        f"{LIST} is unchanged"
    )
    assert (merged.root / LIST).read_bytes() == b"\xff" + KEPT.encode()


def test_a_tree_without_a_list_has_nothing_to_drop(merged: Checkout) -> None:
    assert merged.drop_stale().returncode == 0


# The known-bugs runner, with a stand-in for cargo.

NAME: Final[str] = "tests::lost_reply"


@pytest.mark.parametrize(
    ("code", "output", "outcome"),
    [
        (
            101,
            f"running 1 test\ntest {NAME} ... FAILED\n\ntest result: FAILED. 0 passed; 1 failed",
            "failed",
        ),
        (101, f"running 1 test\ntest {NAME} - should panic ... FAILED\n", "failed"),
        (0, f"running 1 test\ntest {NAME} ... ok\n\ntest result: ok. 1 passed", "passed"),
        (0, "running 0 tests\n\ntest result: ok. 0 passed; 0 failed", "not run"),
        (101, "error[E0425]: cannot find value `x`\nerror: could not compile `b`", "not run"),
        (101, "running 1 test\nthread has overflowed its stack\nerror: test failed", "not run"),
        (101, "test tests::another ... FAILED\n", "not run"),
    ],
)
def test_the_outcome_of_a_run(code: int, output: str, outcome: str) -> None:
    assert runner.classify(runner.Run(code, output), NAME) == outcome


def checkout(tmp_path: Path, manifest: str = '[package]\nname = "ragon-b"\n') -> Path:
    crate = tmp_path / "ragon-rs/b"
    (crate / "src").mkdir(parents=True)
    (crate / "Cargo.toml").write_text(manifest, encoding="utf-8")
    (crate / "src/lib.rs").write_text(RS_SAMPLE, encoding="utf-8")
    return tmp_path


@pytest.mark.parametrize(
    "case",
    [
        (f"{NAME}: test\n", 101, f"test {NAME} ... FAILED\n", 0, "still fails"),
        (f"{NAME}: test\n", 0, f"test {NAME} ... ok\n", 1, "bug #9 looks fixed: remove the mark"),
        (f"{NAME}: test\n", 101, "error: could not compile\n", 1, "did not run"),
        ("0 tests, 0 benchmarks\n", 0, "", 1, "no test matched"),
        ("a::lost_reply: test\nb::lost_reply: test\n", 0, "", 1, "named alike"),
    ],
)
def test_the_runner_expects_each_marked_test_to_fail(
    tmp_path: Path, capsys: pytest.CaptureFixture[str], case: tuple[str, int, str, int, str]
) -> None:
    listing, code, result, status, said = case
    calls: list[list[str]] = []

    def cargo(command: list[str], folder: Path, env: dict[str, str]) -> "runner.Run":
        calls.append(command)
        assert folder == tmp_path / "export"
        return runner.Run(0, listing) if command[-1] == "--list" else runner.Run(code, result)

    assert runner.main(["--export", str(tmp_path / "export")], checkout(tmp_path), cargo) == status
    assert said in capsys.readouterr().out
    assert calls[0] == [
        "cargo",
        "test",
        "--release",
        "-p",
        "ragon-b",
        "lost_reply",
        "--",
        "--ignored",
        "--list",
    ]
    if len(calls) > 1:
        assert calls[1][-4:] == [NAME, "--", "--ignored", "--exact"]


def test_a_crate_with_its_own_workspace_is_run_by_its_manifest(tmp_path: Path) -> None:
    repo = checkout(tmp_path, '[package]\nname = "ragon-b"\n\n[workspace]\n')
    mark = runner.Mark(9, "ragon-rs/b/tests/replies.rs", "lost_reply")
    command, _, env = runner.cargo_call(repo, tmp_path / "export", "standalone-target", mark)
    assert command[3:] == [
        "--manifest-path",
        str(tmp_path / "export/ragon/b/Cargo.toml"),
        "--test",
        "replies",
    ]
    assert env["CARGO_TARGET_DIR"] == "standalone-target"


def test_the_runner_never_runs_cargo_inside_codex(tmp_path: Path) -> None:
    mark = runner.Mark(9, "ragon-rs/b/src/lib.rs", "lost_reply")
    with pytest.raises(ValueError, match="never runs inside codex"):
        runner.cargo_call(checkout(tmp_path), tmp_path / "codex/codex-rs", None, mark)


def test_with_no_marked_test_the_runner_calls_no_cargo(tmp_path: Path) -> None:
    (tmp_path / "ragon-rs").mkdir()

    def cargo(command: list[str], folder: Path, env: dict[str, str]) -> "runner.Run":
        raise AssertionError(command)

    assert runner.main([], tmp_path, cargo) == 0
