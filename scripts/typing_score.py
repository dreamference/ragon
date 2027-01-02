#!/usr/bin/env python3
"""The typing score of this tree: counts and formulas, no model and no network.

The definition is specs/DREAMFERENCE_PYTHON_QUALITY.md, "Strict typing, moved to gradually".
Only files git tracks are read. Python is checked by the pinned mypy in strict mode;
TypeScript and JavaScript are parsed by the repository's own `typescript` package under `node`.

    python scripts/typing_score.py                    # JSON on stdout, one line on stderr
    python scripts/typing_score.py --write-baseline   # also record the strict count per file
"""

import argparse
import ast
import io
import json
import re
import shutil
import subprocess
import sys
import tempfile
import tokenize
from collections import Counter
from collections.abc import Iterable, Sequence
from dataclasses import dataclass
from fractions import Fraction
from pathlib import Path
from typing import Final, TypedDict, cast

REPO_ROOT: Final[Path] = Path(__file__).resolve().parent.parent
BASELINE_NAME: Final[str] = "tests/typing_strict_baseline.json"
PYTHON_SUFFIX: Final[str] = ".py"
JS_SUFFIXES: Final[tuple[str, ...]] = (".js", ".mjs", ".cjs", ".jsx")
TS_SUFFIXES: Final[tuple[str, ...]] = (".ts", ".tsx", ".mts", ".cts")
# Weights of the terms, in points of 100.
PYTHON_WEIGHTS: Final[tuple[int, int, int]] = (50, 30, 20)
TS_WEIGHTS: Final[tuple[int, int]] = (80, 20)
TYPE_IGNORE: Final[re.Pattern[str]] = re.compile(r"#\s*type\s*:\s*ignore")
GENERATED: Final[re.Pattern[str]] = re.compile(r"^\s*(//|/\*|\*).*(GENERATED CODE|@generated)")
GENERATED_HEAD_LINES: Final[int] = 5
# Folders whose second level is a row of its own in the per-package table.
SPLIT_FOLDERS: Final[tuple[str, ...]] = ("dreamference", "desktop", "scripts")
ANY_NAME: Final[str] = "Any"
STATICMETHOD: Final[str] = "staticmethod"
CONSTRUCTOR: Final[str] = "__init__"
TSCONFIG: Final[str] = "tsconfig.json"
BLOCKING_EXIT: Final[int] = 2
# The platform is named so that a Mac or a Windows box counts what Linux counts. Without
# namespace packages, a folder with no __init__.py gives its files one module name, not two.
MYPY_FLAGS: Final[tuple[str, ...]] = (
    "--strict",
    "--platform=linux",
    "--no-namespace-packages",
    "--no-error-summary",
    "--no-pretty",
    "--no-color-output",
)
MYPY_BLOCKER: Final[re.Pattern[str]] = re.compile(r"^(?P<file>[^:\n]+\.py):(?:\d+:)* error: ")

# Reads {"typescript", "root", "files", "projects"} on stdin, writes what the compiler sees.
TS_PROBE: Final[str] = r"""
const input = JSON.parse(require("fs").readFileSync(0, "utf8"));
const ts = require(input.typescript);
const path = require("path");
const root = input.root;
const relative = (name) => path.relative(root, name).split(path.sep).join("/");
const projects = input.projects.map((config) => {
  const host = { ...ts.sys, onUnRecoverableConfigFileDiagnostic: (d) => {
    throw new Error(ts.flattenDiagnosticMessageText(d.messageText, "\n"));
  } };
  const parsed = ts.getParsedCommandLineOfConfigFile(path.join(root, config), {}, host);
  const o = parsed.options;
  const off = ["noImplicitAny", "strictNullChecks", "strictFunctionTypes", "strictBindCallApply",
    "strictPropertyInitialization", "noImplicitThis", "useUnknownInCatchVariables",
    "alwaysStrict", "strictBuiltinIteratorReturn"].some((flag) => o[flag] === false);
  const program = ts.createProgram({ rootNames: parsed.fileNames, options: o });
  const files = program.getSourceFiles().map((f) => relative(f.fileName))
    .filter((f) => !f.startsWith("..") && !f.includes("node_modules")).sort();
  return { config, strict: o.strict === true && !off, checkJs: o.checkJs === true, files };
});
const files = {};
for (const name of input.files) {
  const text = require("fs").readFileSync(path.join(root, name), "utf8");
  const source = ts.createSourceFile(name, text, ts.ScriptTarget.Latest, true);
  let anys = 0;
  let functions = 0;
  const visit = (node) => {
    if (node.kind === ts.SyntaxKind.AnyKeyword) anys += 1;
    if (ts.isFunctionLike(node) && node.body) functions += 1;
    ts.forEachChild(node, visit);
  };
  visit(source);
  const check = source.checkJsDirective;
  files[name] = { any: anys, functions, ignores: (source.commentDirectives || []).length,
    tsCheck: check ? check.enabled : null };
}
process.stdout.write(JSON.stringify({ version: ts.version, projects, files }));
"""


class ScoreError(RuntimeError):
    """A tool the score needs is missing or failed; there is no partial score."""


class Project(TypedDict):
    """One tsconfig.json as the compiler resolves it."""

    config: str
    strict: bool
    checkJs: bool
    files: list[str]


class TsFile(TypedDict):
    """What the compiler's parser counts in one file."""

    any: int
    functions: int
    ignores: int
    tsCheck: bool | None


class Probe(TypedDict):
    """The answer of `TS_PROBE`."""

    version: str
    projects: list[Project]
    files: dict[str, TsFile]


@dataclass
class PythonFile:
    """The counts of one Python file."""

    lines: int = 0
    functions: int = 0
    annotated: int = 0
    untyped: int = 0
    anys: int = 0
    ignores: int = 0


def tracked_files(root: Path, suffixes: tuple[str, ...]) -> list[str]:
    """Return git's regular files (no links, no submodules) ending in one of `suffixes`."""
    listing = subprocess.run(
        ["git", "ls-files", "-s", "-z"], cwd=root, capture_output=True, text=True, check=True
    ).stdout
    found = []
    for entry in listing.split("\0"):
        mode, _, name = entry.partition("\t")
        if mode.startswith("100") and name.endswith(suffixes) and (root / name).is_file():
            found.append(name)
    return sorted(found)


def package_of(path: str) -> str:
    """Return the row of the per-package table a file belongs to."""
    parts = path.split("/")
    if parts[0] in SPLIT_FOLDERS and parts[2:]:
        return "/".join(parts[:2])
    return parts[0] if len(parts) > 1 else "(root)"


def _is_annotated(node: ast.FunctionDef | ast.AsyncFunctionDef, method: bool) -> tuple[bool, bool]:
    """Return (every annotation mypy strict asks for is there, there is any annotation at all)."""
    spec = node.args
    positional = [*spec.posonlyargs, *spec.args]
    static = any(isinstance(d, ast.Name) and d.id == STATICMETHOD for d in node.decorator_list)
    if method and not static:
        positional = positional[1:]
    extra = [a for a in (spec.vararg, spec.kwarg) if a is not None]
    arguments = [*positional, *spec.kwonlyargs, *extra]
    typed = [a for a in arguments if a.annotation is not None]
    some = bool(typed) or node.returns is not None
    returns = node.returns is not None or (node.name == CONSTRUCTOR and bool(typed))
    return returns and len(typed) == len(arguments), some


def _count_any(tree: ast.AST) -> int:
    """Count uses of `Any`, those inside quoted annotations included."""
    total = 0
    quoted: list[ast.expr] = []
    for node in ast.walk(tree):
        if (isinstance(node, ast.Name) and node.id == ANY_NAME) or (
            isinstance(node, ast.Attribute) and node.attr == ANY_NAME
        ):
            total += 1
        elif isinstance(node, ast.arg | ast.AnnAssign) and node.annotation is not None:
            quoted.append(node.annotation)
        elif isinstance(node, ast.FunctionDef | ast.AsyncFunctionDef) and node.returns:
            quoted.append(node.returns)
    return total + sum(_count_quoted(annotation) for annotation in quoted)


def _count_quoted(annotation: ast.expr) -> int:
    """Count `Any` inside the strings of one annotation."""
    total = 0
    for node in ast.walk(annotation):
        if isinstance(node, ast.Constant) and isinstance(node.value, str):
            try:
                total += _count_any(ast.parse(node.value, mode="eval"))
            except SyntaxError:
                continue
    return total


def measure_python_file(source: str) -> PythonFile:
    """Count lines, functions and escape hatches of one file; unparsable text counts lines only."""
    result = PythonFile(lines=len(source.splitlines()))
    try:
        tree = ast.parse(source)
        tokens = list(tokenize.generate_tokens(io.StringIO(source).readline))
    except (SyntaxError, ValueError, tokenize.TokenError):
        return result
    result.ignores = sum(
        1 for t in tokens if t.type == tokenize.COMMENT and TYPE_IGNORE.search(t.string)
    )
    result.anys = _count_any(tree)
    methods = {id(n) for c in ast.walk(tree) if isinstance(c, ast.ClassDef) for n in c.body}
    for node in ast.walk(tree):
        if isinstance(node, ast.FunctionDef | ast.AsyncFunctionDef):
            complete, some = _is_annotated(node, id(node) in methods)
            result.functions += 1
            result.annotated += complete
            result.untyped += not some
    return result


def module_name(root: Path, path: str) -> str:
    """Return the module name mypy gives a file: its stem under the packages that hold it."""
    file = root / path
    parts = [] if file.stem == CONSTRUCTOR else [file.stem]
    folder = file.parent
    while folder != root and (folder / f"{CONSTRUCTOR}.py").is_file():
        parts.insert(0, folder.name)
        folder = folder.parent
    return ".".join(parts)


def batches(root: Path, files: Sequence[str]) -> list[list[str]]:
    """Split files into mypy runs in which no two share a module name."""
    result: list[list[str]] = []
    seen: Counter[str] = Counter()
    for path in sorted(files):
        name = module_name(root, path)
        if seen[name] == len(result):
            result.append([])
        result[seen[name]].append(path)
        seen[name] += 1
    return result


def find_mypy() -> str:
    """Return the mypy beside this interpreter, else the one on PATH."""
    beside = Path(sys.executable).parent / "mypy"
    found = str(beside) if beside.is_file() else shutil.which("mypy")
    if found is None:
        raise ScoreError("mypy is not installed; pip install -e .[dev]")
    return found


def _run_mypy(root: Path, mypy: str, files: Sequence[str], cache: Path, temp: Path) -> Counter[str]:
    """Run mypy strict once over `files` and count the errors reported in each of them.

    A blocking error (a syntax error, one module under two names) stops mypy before it checks
    anything, so the file it names is counted, left out, and the rest is run again.
    """
    counts: Counter[str] = Counter()
    remaining = list(files)
    listing = temp / "files.txt"
    while remaining:
        listing.write_text("".join(f"{f}\n" for f in remaining))
        command = [mypy, *MYPY_FLAGS, "--cache-dir", str(cache), f"@{listing}"]
        result = subprocess.run(command, cwd=root, capture_output=True, text=True)
        found = map(MYPY_BLOCKER.match, result.stdout.splitlines())
        errors = [m["file"].replace("\\", "/") for m in found if m]
        if result.returncode == BLOCKING_EXIT:
            blocked = sorted(set(errors) & set(remaining))
            if not blocked:
                raise ScoreError(f"mypy stopped:\n{result.stdout}{result.stderr}")
            for name in blocked:
                counts[name] += errors.count(name)
                remaining.remove(name)
            continue
        if result.returncode not in (0, 1):
            raise ScoreError(f"mypy failed:\n{result.stdout}{result.stderr}")
        wanted = set(remaining)
        counts.update(name for name in errors if name in wanted)
        break
    return counts


def strict_counts(
    root: Path, files: Sequence[str], mypy: str | None = None, cache: Path | None = None
) -> dict[str, int]:
    """Return the strict-mode error count of each of `files`, zero included."""
    tool = mypy or find_mypy()
    counts: Counter[str] = Counter()
    with tempfile.TemporaryDirectory(prefix="typing-score-") as temp:
        for batch in batches(root, files):
            counts.update(
                _run_mypy(root, tool, batch, cache or Path(temp) / "cache", Path(temp))
            )
    return {name: counts[name] for name in sorted(files)}


def ratio(part: int, whole: int) -> Fraction:
    """Return part/whole, 1 when there is nothing to count."""
    return Fraction(part, whole) if whole else Fraction(1)


def tenth(value: Fraction) -> float:
    """Round down to one decimal, so 100 means that nothing is left."""
    return (value.numerator * 10 // value.denominator) / 10


def free_of(hatches: int, functions: int) -> Fraction:
    """Return 1 with no escape hatch, falling to 0 at one hatch per function."""
    return 1 - min(Fraction(1), Fraction(hatches, max(functions, 1)))


def python_summary(measured: dict[str, PythonFile], errors: dict[str, int]) -> dict[str, object]:
    """Turn the per-file counts into the numbers and the score of a set of Python files."""
    clean = [name for name in measured if errors[name] == 0]
    lines = sum(m.lines for m in measured.values())
    clean_lines = sum(measured[name].lines for name in clean)
    functions = sum(m.functions for m in measured.values())
    annotated = sum(m.annotated for m in measured.values())
    anys = sum(m.anys for m in measured.values())
    ignores = sum(m.ignores for m in measured.values())
    terms = (ratio(clean_lines, lines), ratio(annotated, functions))
    escapes = free_of(anys + ignores, functions)
    score = sum((w * t for w, t in zip(PYTHON_WEIGHTS, (*terms, escapes), strict=True)), Fraction(0))
    return {
        "files": len(measured),
        "files_passing_strict": len(clean),
        "files_passing_percent": tenth(100 * ratio(len(clean), len(measured))),
        "lines": lines,
        "lines_passing_strict": clean_lines,
        "lines_passing_percent": tenth(100 * terms[0]),
        "strict_errors": sum(errors[name] for name in measured),
        "functions": functions,
        "functions_annotated": annotated,
        "functions_annotated_percent": tenth(100 * terms[1]),
        "untyped_defs": sum(m.untyped for m in measured.values()),
        "any": anys,
        "type_ignore": ignores,
        "score": tenth(score),
    }


def measure_python(root: Path, mypy: str | None = None) -> tuple[dict[str, object], dict[str, int]]:
    """Measure every tracked Python file; return the report and the strict count per file."""
    files = tracked_files(root, (PYTHON_SUFFIX,))
    errors = strict_counts(root, files, mypy)
    measured = {
        name: measure_python_file((root / name).read_text(encoding="utf-8", errors="replace"))
        for name in files
    }
    report = python_summary(measured, errors)
    report["packages"] = {
        package: python_summary(
            {n: m for n, m in measured.items() if package_of(n) == package}, errors
        )
        for package in sorted({package_of(n) for n in files})
    }
    return report, errors


def typescript_summary(
    names: Iterable[str], lines: dict[str, int], probe: Probe
) -> dict[str, object]:
    """Turn the compiler's counts into the numbers and the score of a set of TS/JS files."""
    chosen = sorted(names)
    strict = {f for p in probe["projects"] if p["strict"] for f in p["files"]}
    strict_js = {f for p in probe["projects"] if p["strict"] and p["checkJs"] for f in p["files"]}
    check_js = {f for p in probe["projects"] if p["checkJs"] for f in p["files"]}
    checked = 0
    plain, plain_unchecked = 0, 0
    for name in chosen:
        pragma = probe["files"][name]["tsCheck"]
        javascript = name.endswith(JS_SUFFIXES)
        opted_in = name in (strict_js if javascript else strict) or (
            javascript and pragma is True and name in strict
        )
        if opted_in and pragma is not False:
            checked += lines[name]
        if javascript:
            plain += lines[name]
            if pragma is False or not (pragma or name in check_js):
                plain_unchecked += lines[name]
    total = sum(lines[name] for name in chosen)
    anys = sum(probe["files"][name]["any"] for name in chosen)
    ignores = sum(probe["files"][name]["ignores"] for name in chosen)
    functions = sum(probe["files"][name]["functions"] for name in chosen)
    terms = (ratio(checked, total), free_of(anys + ignores, functions))
    score = sum((w * t for w, t in zip(TS_WEIGHTS, terms, strict=True)), Fraction(0))
    return {
        "files": len(chosen),
        "plain_js_files": sum(1 for name in chosen if name.endswith(JS_SUFFIXES)),
        "lines": total,
        "lines_checked_strict": checked,
        "lines_checked_strict_percent": tenth(100 * terms[0]),
        "plain_js_lines": plain,
        "plain_js_lines_unchecked": plain_unchecked,
        "plain_js_unchecked_percent": tenth(100 * ratio(plain_unchecked, plain)),
        "functions": functions,
        "any": anys,
        "ts_ignore": ignores,
        "score": tenth(score),
    }


def is_generated(text: str) -> bool:
    """Say whether a file's head marks it as written by a program."""
    return any(GENERATED.match(line) for line in text.splitlines()[:GENERATED_HEAD_LINES])


def find_typescript(root: Path, projects: Sequence[str]) -> str:
    """Return the repository's `typescript` package: the first a project has installed."""
    for config in projects:
        package = (root / config).parent / "node_modules" / "typescript"
        if package.is_dir():
            return str(package.resolve())
    raise ScoreError("no node_modules/typescript beside a tsconfig.json; run npm ci, or --typescript")


def measure_typescript(
    root: Path, typescript: str | None = None, node: str | None = None
) -> dict[str, object]:
    """Measure every tracked TypeScript and JavaScript file that no program generated."""
    binary = node or shutil.which("node")
    if binary is None:
        raise ScoreError("node is not installed")
    lines: dict[str, int] = {}
    generated = 0
    for name in tracked_files(root, TS_SUFFIXES + JS_SUFFIXES):
        text = (root / name).read_text(encoding="utf-8", errors="replace")
        if is_generated(text):
            generated += 1
        else:
            lines[name] = len(text.splitlines())
    projects = [f for f in tracked_files(root, (TSCONFIG,)) if Path(f).name == TSCONFIG]
    request = {
        "root": str(root.resolve()),
        "files": sorted(lines),
        "projects": projects,
        "typescript": typescript or find_typescript(root, projects),
    }
    result = subprocess.run(
        [binary, "-e", TS_PROBE], input=json.dumps(request), capture_output=True, text=True
    )
    if result.returncode != 0:
        raise ScoreError(f"the TypeScript probe failed:\n{result.stderr}")
    probe = cast(Probe, json.loads(result.stdout))
    report = typescript_summary(lines, lines, probe)
    report["generated_files_left_out"] = generated
    report["typescript"] = probe["version"]
    report["projects"] = [
        {
            "config": p["config"],
            "strict": p["strict"],
            "checkJs": p["checkJs"],
            "files": len(p["files"]),
        }
        for p in probe["projects"]
    ]
    report["packages"] = {
        package: typescript_summary(
            [n for n in lines if package_of(n) == package], lines, probe
        )
        for package in sorted({package_of(n) for n in lines})
    }
    return report


def baseline_rises(errors: dict[str, int], baseline: dict[str, int]) -> list[str]:
    """Return one line per file whose strict count is above what the baseline allows."""
    return [
        f"{name}: {count} strict errors, the baseline allows {baseline.get(name, 0)}"
        for name, count in sorted(errors.items())
        if count > baseline.get(name, 0)
    ]


def load_baseline(path: Path) -> dict[str, int]:
    """Return the recorded strict count per file."""
    return cast("dict[str, int]", json.loads(path.read_text(encoding="utf-8"))["files"])


def write_baseline(
    path: Path, errors: dict[str, int], mypy_version: str, allow_raise: bool
) -> None:
    """Record the strict count per file; refuse to raise one unless allowed."""
    if path.exists() and not allow_raise:
        risen = baseline_rises(errors, load_baseline(path))
        if risen:
            raise ScoreError("refusing to raise the baseline (--allow-raise):\n" + "\n".join(risen))
    payload = {"files": errors, "mypy": mypy_version, "total": sum(errors.values())}
    path.write_text(json.dumps(payload, indent=0, sort_keys=True) + "\n", encoding="utf-8")


def main(argv: Sequence[str] | None = None) -> int:
    """Print the score as JSON on stdout and one line for a person on stderr."""
    parser = argparse.ArgumentParser(description=(__doc__ or "").splitlines()[0])
    parser.add_argument("--root", type=Path, default=REPO_ROOT, help="the checkout to measure")
    parser.add_argument("--mypy", help="the mypy to run")
    parser.add_argument("--node", help="the node to run")
    parser.add_argument("--typescript", help="a `typescript` package directory")
    parser.add_argument("--no-typescript", action="store_true", help="measure Python only")
    parser.add_argument("--write-baseline", action="store_true", help=f"record {BASELINE_NAME}")
    parser.add_argument("--allow-raise", action="store_true", help="let a baseline count rise")
    args = parser.parse_args(argv)
    root = args.root.resolve()
    try:
        mypy = args.mypy or find_mypy()
        python, errors = measure_python(root, mypy)
        version = subprocess.run([mypy, "--version"], capture_output=True, text=True, check=True)
        python["mypy"] = version.stdout.split()[1]
        typescript = (
            None if args.no_typescript else measure_typescript(root, args.typescript, args.node)
        )
        if args.write_baseline:
            write_baseline(
                root / BASELINE_NAME, errors, str(python["mypy"]), allow_raise=args.allow_raise
            )
    except ScoreError as error:
        sys.stderr.write(f"typing score: {error}\n")
        return 1
    report = {"python": python, "typescript": typescript}
    sys.stdout.write(json.dumps(report, indent=1, sort_keys=True) + "\n")
    other = "not measured"
    if typescript is not None:
        share = typescript["lines_checked_strict_percent"]
        other = f"{typescript['score']}/100 ({share}% of lines checked strictly)"
    sys.stderr.write(
        f"typing score: Python {python['score']}/100 ({python['strict_errors']} strict errors, "
        f"{python['lines_passing_percent']}% of lines pass), TypeScript/JavaScript {other}\n"
    )
    return 0


if __name__ == "__main__":
    sys.exit(main())
