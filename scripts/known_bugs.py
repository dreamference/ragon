"""The list of open bugs with a failing test, ``tests/known_bugs.txt``, and the marks it lists.

A row is right exactly when a test of the same tree carries its mark (docs/dev/testing.md);
``tests/test_known_bugs.py`` checks both ways. ``drop-stale`` removes the rows without a mark, which a
union merge brings back after a fix removed them. It never adds a row: a mark without one stays an error.

    python scripts/known_bugs.py drop-stale [--repo CHECKOUT]
"""

import argparse
import ast
import re
import subprocess
import sys
from pathlib import Path
from typing import Final

from known_bugs_rust import rust_marks

REPO: Final[Path] = Path(__file__).resolve().parents[1]
LIST: Final[str] = "tests/known_bugs.txt"
UNREADABLE: Final[int] = 3

BUG: Final[re.Pattern[str]] = re.compile(r"\bbug\s*#(\d+)", re.IGNORECASE)
TS_MARK: Final[re.Pattern[str]] = re.compile(
    r"^[ \t]*(?:test|it)\.(?:fails|failing)\s*\(\s*(['\"`])((?:\\.|(?!\1).)*)\1", re.MULTILINE
)
TS_SUFFIXES: Final[tuple[str, ...]] = (".ts", ".tsx", ".mts", ".cts", ".js", ".mjs", ".cjs")
FOREIGN: Final[frozenset[str]] = frozenset(
    {"codex", "vendor", "vendored", "third_party", "node_modules"}
)

Entry = tuple[int, str, str]


class UnreadableTreeError(ValueError):
    """The marks or the list of a tree cannot be read; the text names the places."""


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
        if getattr(call.func, "attr", None) != "xfail":
            continue
        if any(kw.arg == "reason" and isinstance(kw.value, ast.Name) for kw in call.keywords):
            errors.append(f"{path}:{call.lineno}: write the xfail reason as a string literal")
            continue
        if not BUG.search(_said(call)):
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
    marks, errors = rust_marks(path, text)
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


def _tracked(repo: Path, *options: str) -> list[str]:
    """What ``git ls-files`` names in ``repo``."""
    done = subprocess.run(
        ["git", "ls-files", "-z", *options], cwd=repo, check=True, capture_output=True, text=True
    )
    return [name for name in done.stdout.split("\0") if name]


def _read(repo: Path, name: str) -> bytes:
    """The content of a file that the index has.

    Raises:
        UnreadableTreeError: It is not a readable file on disk, as in a sparse checkout.
    """
    unreadable = f"{name} is in the index and not a readable file on disk"
    file = repo / name
    if not file.is_file():  # before it is opened: a named pipe would block
        raise UnreadableTreeError(unreadable)
    try:
        return file.read_bytes()
    except OSError as error:
        raise UnreadableTreeError(unreadable) from error


def repository_sources(repo: Path = REPO, *, untracked: bool = True) -> dict[str, str]:
    """Ragon's own Python, Rust and TypeScript sources: never ``codex/`` or a vendored tree.

    Raises:
        UnreadableTreeError: Without ``untracked`` the tree is the one that a commit holds, and a file of
            it cannot be read from disk, so nobody can say which marks it carries.
    """
    others = ("--others", "--exclude-standard") if untracked else ()
    sources: dict[str, str] = {}
    for name in _tracked(repo, "--cached", *others):
        if not name.endswith((".py", ".rs", *TS_SUFFIXES)) or FOREIGN & set(Path(name).parts):
            continue
        if not untracked or (repo / name).is_file():
            text = _read(repo, name).decode("utf-8", errors="replace")
            sources[name] = text.replace("\r\n", "\n").replace("\r", "\n")
    return sources


def without_stale_rows(sources: dict[str, str], text: str) -> str:
    """The list without the rows whose test has no such mark; every other line stays as it is.

    Raises:
        UnreadableTreeError: A source, a mark or a line of the list cannot be read, so nobody can say
            which rows are stale.
    """
    try:
        marks, errors = scan(sources)
    except (SyntaxError, ValueError, RecursionError) as error:
        raise UnreadableTreeError(f"a source cannot be parsed: {error}") from error
    errors += listed(text)[1]
    if errors:
        raise UnreadableTreeError("; ".join(errors))
    return "".join(line for line in text.splitlines(keepends=True) if listed(line)[0] <= marks)


def main(argv: list[str] | None = None) -> int:
    """Drop the stale rows of a checkout's list. Only a list that the index has is one; another file with
    its name is left alone.

    Returns:
        int: 0 when every row that is left has its mark, `UNREADABLE` when the tree cannot be read;
        then the list is as it was.
    """
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("command", choices=["drop-stale"])
    parser.add_argument(
        "--repo", type=Path, default=REPO, help="the checkout (this one by default)"
    )
    repo = parser.parse_args(argv).repo
    if LIST not in _tracked(repo, "--cached", "--", LIST):
        return 0
    file = repo / LIST
    try:
        if file.is_symlink():
            raise UnreadableTreeError("it is a link")
        before = _read(repo, LIST).decode("utf-8")
        after = without_stale_rows(repository_sources(repo, untracked=False), before)
    except (UnreadableTreeError, UnicodeDecodeError) as error:
        print(f"{LIST} is unchanged: {error}", file=sys.stderr)
        return UNREADABLE
    if after != before:
        file.write_bytes(after.encode("utf-8"))
    kept = after.splitlines()
    for line in dict.fromkeys(before.splitlines()):
        if line not in kept:
            print(f"dropped {line}")
    return 0


if __name__ == "__main__":
    sys.exit(main())
