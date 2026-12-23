"""Guard for tests that are expected to fail because their bug is still open (docs/dev/testing.md).

Every expected-to-fail mark that names a bug has its line in ``tests/known_bugs.txt`` and every line
has its mark. Also the outcome rules of ``scripts/known_bugs_rust.py``, with stand-in cargo output.
"""

import ast
import importlib.util
import re
import subprocess
from pathlib import Path
from typing import Final

import pytest

REPO: Final[Path] = Path(__file__).resolve().parents[1]
LIST: Final[str] = "tests/known_bugs.txt"

_SPEC = importlib.util.spec_from_file_location(
    "known_bugs_rust", REPO / "scripts/known_bugs_rust.py"
)
runner = importlib.util.module_from_spec(_SPEC)
_SPEC.loader.exec_module(runner)

BUG: Final[re.Pattern[str]] = re.compile(r"\bbug\s*#(\d+)", re.IGNORECASE)
TS_MARK: Final[re.Pattern[str]] = re.compile(
    r"^[ \t]*(?:test|it)\.(?:fails|failing)\s*\(\s*(['\"`])((?:\\.|(?!\1).)*)\1", re.MULTILINE
)
TS_SUFFIXES: Final[tuple[str, ...]] = (".ts", ".tsx", ".mts", ".cts", ".js", ".mjs", ".cjs")
FOREIGN: Final[frozenset[str]] = frozenset(
    {"codex", "vendor", "vendored", "third_party", "node_modules"}
)

Entry = tuple[int, str, str]


def _decorated(tree: ast.Module) -> dict[int, str]:
    """Map every node inside a function's decorators to the function's name (``Class::name`` in a class)."""
    owners: dict[int, str] = {}
    waiting: list[tuple[ast.AST, str]] = [(tree, "")]
    while waiting:
        node, scope = waiting.pop()
        for child in ast.iter_child_nodes(node):
            if isinstance(child, ast.ClassDef):
                waiting.append((child, f"{scope}{child.name}::"))
                continue
            for decorator in getattr(child, "decorator_list", []):
                owners.update(dict.fromkeys(map(id, ast.walk(decorator)), scope + child.name))
            waiting.append((child, scope))
    return owners


def _said(call: ast.Call) -> str:
    """Every string an ``xfail`` call gives as its condition or reason."""
    given = [*call.args, *(keyword.value for keyword in call.keywords if keyword.arg == "reason")]
    parts = (part for value in given for part in ast.walk(value) if isinstance(part, ast.Constant))
    return " ".join(part.value for part in parts if isinstance(part.value, str))


def _bug_mark(call: ast.Call) -> int | str:
    """The bug number of a well-written mark, else what is wrong with it."""
    keywords = {keyword.arg: getattr(keyword.value, "value", None) for keyword in call.keywords}
    match = re.match(r"bug #(\d+): \S", str(keywords.get("reason")))
    if not match:
        return 'write reason="bug #N: <reported error>"'
    if keywords.get("strict") is not True:
        return "a bug mark needs strict=True, or a fix would hide behind it"
    return int(match.group(1))


def python_marks(path: str, text: str) -> tuple[list[Entry], list[str]]:
    """The bug marks of a Python source. Read from the syntax tree, so strings and comments are not marks."""
    tree = ast.parse(text)
    owners = _decorated(tree)
    marks: list[Entry] = []
    errors: list[str] = []
    for call in (node for node in ast.walk(tree) if isinstance(node, ast.Call)):
        if getattr(call.func, "attr", None) != "xfail" or not BUG.search(_said(call)):
            continue
        number = _bug_mark(call)
        if isinstance(number, str):
            errors.append(f"{path}:{call.lineno}: {number}")
        elif id(call) not in owners:
            errors.append(
                f"{path}:{call.lineno}: put the bug mark in the decorators of the test function itself"
            )
        else:
            marks.append((number, path, owners[id(call)]))
    return marks, errors


def typescript_marks(path: str, text: str) -> list[Entry]:
    """The bug marks of a TypeScript or JavaScript source: the number is in the title or the line above."""
    marks: list[Entry] = []
    for match in TS_MARK.finditer(text):
        title = match.group(2)
        above = text[: match.start()].splitlines()[-1:]
        found = BUG.search(title) or (
            above and above[0].lstrip().startswith("//") and BUG.search(above[0])
        )
        if found:
            marks.append((int(found.group(1)), path, title))
    return marks


def rust_entries(path: str, text: str) -> tuple[list[Entry], list[str]]:
    """The bug marks of a Rust source, found as the known-bugs runner finds them."""
    marks, errors = runner.rust_marks(path, text)
    return [(mark.issue, mark.path, mark.name) for mark in marks], errors


def scan(sources: dict[str, str]) -> tuple[set[Entry], list[str]]:
    """Every bug mark of the given sources (path to content) and every malformed one."""
    marks: set[Entry] = set()
    errors: list[str] = []
    for path, text in sources.items():
        if path.endswith(".py"):
            found, wrong = python_marks(path, text) if "xfail" in text else ([], [])
        elif path.endswith(".rs"):
            found, wrong = rust_entries(path, text)
        else:
            found, wrong = typescript_marks(path, text), []
        marks.update(found)
        errors += wrong
    return marks, errors


def listed(text: str) -> tuple[set[Entry], list[str]]:
    """The entries of ``known_bugs.txt``."""
    entries: set[Entry] = set()
    errors: list[str] = []
    for number, line in enumerate(text.splitlines(), 1):
        if not line.strip() or line.startswith("#"):
            continue
        match = re.fullmatch(r"(\d+) ([^\s:]+)::(.*\S)", line)
        if match:
            entries.add((int(match.group(1)), match.group(2), match.group(3)))
        else:
            errors.append(f"{LIST}:{number}: not '<issue number> <repo path>::<test name>'")
    return entries, errors


def differences(sources: dict[str, str], text: str) -> list[str]:
    """What is wrong between the marks in ``sources`` and the list ``text``; empty when they agree."""
    marks, errors = scan(sources)
    entries, wrong = listed(text)
    errors += wrong
    errors += [
        f"missing in {LIST}: {n} {path}::{name}" for n, path, name in sorted(marks - entries)
    ]
    errors += [
        f"stale line in {LIST}, no such mark: {n} {path}::{name}"
        for n, path, name in sorted(entries - marks)
    ]
    return errors


def repository_sources() -> dict[str, str]:
    """Ragon's own Python, Rust and TypeScript sources: never ``codex/`` or a vendored tree."""
    names = subprocess.run(
        ["git", "ls-files", "-z", "--cached", "--others", "--exclude-standard"],
        cwd=REPO,
        check=True,
        capture_output=True,
        text=True,
    ).stdout.split("\0")
    sources: dict[str, str] = {}
    for name in names:
        file = REPO / name
        if (
            name.endswith((".py", ".rs", *TS_SUFFIXES))
            and not FOREIGN & set(Path(name).parts)
            and file.is_file()
        ):
            sources[name] = file.read_text(encoding="utf-8", errors="replace")
    return sources


def test_every_bug_mark_is_listed_and_every_line_has_its_mark() -> None:
    assert differences(repository_sources(), (REPO / LIST).read_text(encoding="utf-8")) == []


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
