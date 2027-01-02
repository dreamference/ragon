"""`scripts/typing_score.py`: its counts and formulas on small trees (PYTHON_QUALITY §12)."""

import json
import shutil
import subprocess
import sys
from fractions import Fraction
from pathlib import Path

import pytest
from test_code_quality import REPO_ROOT, require_tool
from test_typing import MYPY_VERSION

sys.path.insert(0, str(REPO_ROOT / "scripts"))

import typing_score as score

TYPED = "def add(a: int, b: int) -> int:\n    return a + b\n"
UNTYPED = "def add(a, b):\n    return a + b\n"


def _tree(root: Path, files: dict[str, str]) -> Path:
    """Write `files` into a git repository at `root` and stage them."""
    for name, text in files.items():
        (root / name).parent.mkdir(parents=True, exist_ok=True)
        (root / name).write_text(text, encoding="utf-8")
    subprocess.run(["git", "init", "-q"], cwd=root, check=True)
    subprocess.run(["git", "add", "-A"], cwd=root, check=True)
    return root


def test_only_tracked_regular_files_are_read(tmp_path: Path) -> None:
    _tree(tmp_path, {"a.py": TYPED})
    (tmp_path / "untracked.py").write_text(UNTYPED, encoding="utf-8")
    (tmp_path / "link.py").symlink_to("a.py")
    subprocess.run(["git", "add", "link.py"], cwd=tmp_path, check=True)
    assert score.tracked_files(tmp_path, (".py",)) == ["a.py"]


def test_files_that_share_a_module_name_go_into_separate_runs(tmp_path: Path) -> None:
    names = ["one/run.py", "two/run.py", "pkg/__init__.py", "pkg/run.py"]
    _tree(tmp_path, dict.fromkeys(names, ""))
    assert score.module_name(tmp_path, "pkg/run.py") == "pkg.run"
    assert score.module_name(tmp_path, "pkg/__init__.py") == "pkg"
    assert score.batches(tmp_path, names) == [
        ["one/run.py", "pkg/__init__.py", "pkg/run.py"],
        ["two/run.py"],
    ]


def test_strict_counts_every_file_and_survives_a_file_mypy_cannot_read(tmp_path: Path) -> None:
    files = {"one/run.py": UNTYPED, "two/run.py": TYPED, "broken.py": "def (:\n"}
    _tree(tmp_path, files)
    mypy = require_tool("mypy", MYPY_VERSION)
    counts = score.strict_counts(tmp_path, list(files), mypy)
    assert counts["two/run.py"] == 0
    assert counts["one/run.py"] > 0
    assert counts["broken.py"] > 0


def test_one_file_counts_its_functions_and_escape_hatches() -> None:
    source = (
        "from typing import Any\n"
        "def a(x: Any) -> 'list[Any]':\n    return [x]  # type: ignore\n"
        "def b(x, y: int):\n    return x\n"
        "def c():\n    return '# type: ignore'\n"
        "class D:\n    def __init__(self, n: int):\n        self.n = n\n"
        "    def e(self) -> None:\n        pass\n"
    )
    measured = score.measure_python_file(source)
    assert (measured.functions, measured.annotated, measured.untyped) == (5, 3, 1)
    assert (measured.anys, measured.ignores, measured.lines) == (2, 1, 12)


def test_the_python_score_is_the_weighted_formula() -> None:
    measured = {
        "a.py": score.PythonFile(lines=30, functions=2, annotated=2),
        "b.py": score.PythonFile(lines=70, functions=2, annotated=0, anys=1),
    }
    report = score.python_summary(measured, {"a.py": 0, "b.py": 4})
    assert report["score"] == 45.0  # 15 for lines, 15 for functions, 15 for escapes
    assert report["strict_errors"] == 4
    assert report["files_passing_percent"] == 50.0


def test_a_score_of_100_means_nothing_is_left() -> None:
    assert score.tenth(100 - Fraction(1, 10_000)) == 99.9
    assert score.tenth(Fraction(100)) == 100.0


def test_the_typescript_score_knows_checkjs_and_the_file_pragmas() -> None:
    names = ["a.ts", "nocheck.ts", "plain.js", "opted.js", "outside.ts"]
    counted = {n: score.TsFile(any=0, functions=1, ignores=0, tsCheck=None) for n in names}
    counted["nocheck.ts"]["tsCheck"] = False
    counted["opted.js"]["tsCheck"] = True
    counted["a.ts"]["any"] = 1
    project = score.Project(config="tsconfig.json", strict=True, checkJs=False, files=names[:4])
    probe = score.Probe(version="0", projects=[project], files=counted)
    report = score.typescript_summary(names, dict.fromkeys(names, 10), probe)
    assert report["lines_checked_strict"] == 20  # a.ts and opted.js
    assert report["plain_js_lines_unchecked"] == 10
    assert report["score"] == 48.0  # 80 * 20/50 + 20 * (1 - 1/5)


def test_the_compiler_is_asked_and_generated_files_are_left_out(tmp_path: Path) -> None:
    node = shutil.which("node")
    typescript = REPO_ROOT / "desktop" / "ui" / "node_modules" / "typescript"
    if node is None or not typescript.is_dir():
        pytest.skip("node and desktop/ui's typescript are not installed here")
    _tree(
        tmp_path,
        {
            "tsconfig.json": '{"compilerOptions": {"strict": true}, "include": ["src"]}',
            "src/a.ts": "// @ts-ignore\nexport const f = (x: any): string => x;\n",
            "src/made.ts": "// GENERATED CODE! DO NOT MODIFY BY HAND!\nexport type A = any;\n",
            "tool.js": "function g() {}\n",
        },
    )
    report = score.measure_typescript(tmp_path, str(typescript), node)
    counted = (report["files"], report["any"], report["ts_ignore"], report["functions"])
    assert counted == (2, 1, 1, 2)
    assert report["generated_files_left_out"] == 1
    assert report["lines_checked_strict"] == 2


def test_the_baseline_records_counts_and_refuses_to_raise_one(tmp_path: Path) -> None:
    path = tmp_path / "baseline.json"
    score.write_baseline(path, {"a.py": 2, "b.py": 0}, "1.0", allow_raise=False)
    assert score.load_baseline(path) == {"a.py": 2, "b.py": 0}
    assert score.baseline_rises({"a.py": 1, "new.py": 1}, score.load_baseline(path)) == [
        "new.py: 1 strict errors, the baseline allows 0"
    ]
    with pytest.raises(score.ScoreError):
        score.write_baseline(path, {"a.py": 3}, "1.0", allow_raise=False)
    score.write_baseline(path, {"a.py": 3}, "1.0", allow_raise=True)
    assert json.loads(path.read_text(encoding="utf-8"))["total"] == 3


def test_the_same_tree_gives_the_same_bytes(
    tmp_path: Path, capsys: pytest.CaptureFixture[str]
) -> None:
    _tree(tmp_path, {"dreamference/a/b.py": UNTYPED, "tests/test_b.py": TYPED})
    arguments = ["--root", str(tmp_path), "--no-typescript"]
    arguments += ["--mypy", require_tool("mypy", MYPY_VERSION)]
    outputs = []
    for _ in range(2):
        assert score.main(arguments) == 0
        outputs.append(capsys.readouterr().out)
    assert outputs[0] == outputs[1]
    assert set(json.loads(outputs[0])["python"]["packages"]) == {"dreamference/a", "tests"}
