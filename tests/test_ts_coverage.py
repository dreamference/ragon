"""TypeScript package totals from vitest json-summary reports (synthetic data, offline)."""

import json
import subprocess
import sys
from pathlib import Path
from typing import Final

ROOT: Final = Path(__file__).resolve().parents[1]
SCRIPT: Final = str(ROOT / "scripts/coverage.py")


def metric(covered: int, total: int) -> dict:
    return {"total": total, "covered": covered, "skipped": 0, "pct": 0}


def entry(lines: tuple[int, int], branches: tuple[int, int]) -> dict:
    return {"lines": metric(*lines), "branches": metric(*branches)}


def report(base: str = "/work/x/desktop/ui") -> dict:
    return {
        "total": entry((15, 20), (3, 6)),
        f"{base}/src/a.ts": entry((10, 12), (1, 4)),
        f"{base}/src/b.tsx": entry((5, 8), (2, 2)),
    }


def run(package: str, data: dict, tmp_path: Path, *extra: str) -> subprocess.CompletedProcess:
    path = tmp_path / "coverage-summary.json"
    path.write_text(json.dumps(data))
    return subprocess.run(
        [sys.executable, SCRIPT, "table", "--ts-json", f"{package}={path}", *extra],
        capture_output=True,
        text=True,
    )


def test_ts_package_reports_line_and_branch_numbers(tmp_path):
    result = run("ts:desktop-ui", report(), tmp_path)
    assert result.returncode == 0, result.stderr
    assert "ts:desktop-ui\t2\t15/20 (75.0%)\t3/6 (50.0%)\tunknown" in result.stdout
    rows = json.loads(run("ts:desktop-ui", report(), tmp_path, "--json").stdout)["components"]
    row = rows[0]
    assert row["totals"] == {"lines": 20, "lines_covered": 15, "branches": 6, "branches_covered": 3}
    assert [f["path"] for f in row["files"]] == ["desktop/ui/src/a.ts", "desktop/ui/src/b.tsx"]


def test_windows_absolute_paths_and_relative_paths_are_accepted(tmp_path):
    data = report("C:\\build\\desktop\\ui")
    assert run("ts:desktop-ui", data, tmp_path).returncode == 0
    data = {"total": entry((1, 1), (0, 0)), "desktop/electron/src/x.ts": entry((1, 1), (0, 0))}
    assert "1/1 (100.0%)\t0/0 (n/a)" in run("ts:desktop-electron", data, tmp_path).stdout


def test_malformed_reports_fail(tmp_path):
    cases = {}
    broken = report()
    del broken["/work/x/desktop/ui/src/a.ts"]["branches"]
    cases["missing metric"] = broken
    broken = report()
    broken["/work/x/desktop/ui/src/a.ts"]["lines"]["covered"] = 13
    broken["total"] = entry((18, 20), (3, 6))  # consistent with the files: only the bound fails
    cases["covered above total"] = broken
    broken = report()
    broken["/work/x/desktop/ui/src/a.ts"]["lines"]["total"] = "12"
    cases["string count"] = broken
    broken = report()
    broken["total"] = entry((16, 20), (3, 6))
    cases["total disagrees with files"] = broken
    broken = report()
    del broken["total"]
    cases["no total"] = broken
    cases["outside package"] = report("/work/x/desktop/electron")
    cases["not a report"] = ["lines"]
    for name, data in cases.items():
        result = run("ts:desktop-ui", data, tmp_path)
        assert result.returncode == 2, name
        assert "invalid coverage input" in result.stderr, name
        assert not result.stdout, name


def test_unknown_package_fails(tmp_path):
    result = run("ts:nope", report(), tmp_path)
    assert result.returncode == 2
    assert "unknown TypeScript package" in result.stderr


def test_empty_and_duplicate_inputs_fail(tmp_path):
    ui = "C:/work/x/desktop/ui/src/a.ts"
    cases = {
        "null total": {"total": None},
        "fileless positive total": {"total": entry((3, 5), (0, 0))},
        "duplicate canonical path": {
            "total": entry((2, 2), (0, 0)),
            ui: entry((1, 1), (0, 0)),
            "C:\\work\\x\\desktop\\ui\\src\\a.ts": entry((1, 1), (0, 0)),
        },
    }
    for name, data in cases.items():
        result = run("ts:desktop-ui", data, tmp_path)
        assert result.returncode == 2, name
        assert "invalid coverage input" in result.stderr, name
        assert not result.stdout, name
    assert run("ts:desktop-ui", {"total": entry((0, 0), (0, 0))}, tmp_path).returncode == 0


def test_repeated_package_flag_fails(tmp_path):
    path = tmp_path / "coverage-summary.json"
    path.write_text(json.dumps(report()))
    flag = f"ts:desktop-ui={path}"
    result = subprocess.run(
        [sys.executable, SCRIPT, "table", "--ts-json", flag, "--ts-json", flag],
        capture_output=True,
        text=True,
    )
    assert result.returncode == 2
    assert "given twice" in result.stderr
    assert not result.stdout


def test_json_scope_python_only_and_mixed(tmp_path):
    python = str(ROOT / "tests/coverage/python_branch.json")
    only = subprocess.run(
        [sys.executable, SCRIPT, "table", "--python-json", python, "--json"],
        capture_output=True,
        text=True,
        cwd=ROOT,
    )
    assert json.loads(only.stdout)["scope"] == "reported Python files"
    mixed = run("ts:desktop-ui", report(), tmp_path, "--python-json", python, "--json")
    assert json.loads(mixed.stdout)["scope"] == "reported files"


def run_raw(text: str, tmp_path: Path) -> subprocess.CompletedProcess:
    path = tmp_path / "raw-summary.json"
    path.write_text(text)
    return subprocess.run(
        [sys.executable, SCRIPT, "table", "--ts-json", f"ts:desktop-ui={path}"],
        capture_output=True,
        text=True,
    )


def test_repeated_json_member_names_fail(tmp_path):
    one, two = json.dumps(entry((1, 2), (0, 0))), json.dumps(entry((2, 2), (0, 0)))
    text = (
        '{"total": '
        + two
        + ', "desktop/ui/src/a.ts": '
        + one
        + ', "desktop/ui/src/a.ts": '
        + two
        + "}"
    )
    result = run_raw(text, tmp_path)
    assert result.returncode == 2
    assert "repeated member" in result.stderr
    assert not result.stdout
    good = '{"total": ' + two + ', "desktop/ui/src/a.ts": ' + two + "}"
    assert run_raw(good, tmp_path).returncode == 0


def test_absolute_path_under_an_ancestor_named_like_the_package(tmp_path):
    nested = "/work/desktop/ui/repo/desktop/ui/src/a.ts"
    data = {"total": entry((1, 1), (0, 0)), nested: entry((1, 1), (0, 0))}
    result = run("ts:desktop-ui", data, tmp_path, "--json")
    assert result.returncode == 0, result.stderr
    files = json.loads(result.stdout)["components"][0]["files"]
    assert [f["path"] for f in files] == ["desktop/ui/src/a.ts"]
    both = {
        "total": entry((2, 2), (0, 0)),
        nested: entry((1, 1), (0, 0)),
        "desktop/ui/src/a.ts": entry((1, 1), (0, 0)),
    }
    result = run("ts:desktop-ui", both, tmp_path)
    assert result.returncode == 2
    assert "duplicate file path" in result.stderr
    assert not result.stdout


def test_distinct_nested_package_marker_files_are_preserved(tmp_path):
    nested_src = "/work/repo/desktop/ui/src/desktop/ui/src/a.ts"
    sibling = "/work/repo/desktop/ui/src/a.ts"
    data = {
        "total": entry((2, 2), (1, 2)),
        nested_src: entry((1, 1), (1, 1)),
        sibling: entry((1, 1), (0, 1)),
    }
    table = run("ts:desktop-ui", data, tmp_path)
    assert table.returncode == 0, table.stderr
    assert "ts:desktop-ui\t2\t2/2 (100.0%)\t1/2 (50.0%)\tunknown" in table.stdout
    detail = run("ts:desktop-ui", data, tmp_path, "--json")
    assert detail.returncode == 0, detail.stderr
    files = json.loads(detail.stdout)["components"][0]["files"]
    assert [f["path"] for f in files] == [
        "desktop/ui/src/desktop/ui/src/a.ts",
        "desktop/ui/src/a.ts",
    ]
    non_src_nested = "/work/repo/desktop/ui/src/desktop/ui/a.ts"
    single = {"total": entry((1, 1), (0, 0)), non_src_nested: entry((1, 1), (0, 0))}
    single_detail = run("ts:desktop-ui", single, tmp_path, "--json")
    assert single_detail.returncode == 0, single_detail.stderr
    assert [f["path"] for f in json.loads(single_detail.stdout)["components"][0]["files"]] == [
        "desktop/ui/src/desktop/ui/a.ts"
    ]


def test_duplicate_spellings_of_nested_file_fail(tmp_path):
    nested_abs = "/work/repo/desktop/ui/src/desktop/ui/src/a.ts"
    nested_rel = "desktop/ui/src/desktop/ui/src/a.ts"
    disambiguated = {
        "total": entry((3, 3), (0, 0)),
        nested_abs: entry((1, 1), (0, 0)),
        "/work/repo/desktop/ui/src/b.ts": entry((1, 1), (0, 0)),
        nested_rel: entry((1, 1), (0, 0)),
    }
    result = run("ts:desktop-ui", disambiguated, tmp_path)
    assert result.returncode == 2
    assert "duplicate file path" in result.stderr
    assert not result.stdout

    pair = {
        "total": entry((2, 2), (0, 0)),
        nested_abs: entry((1, 1), (0, 0)),
        nested_rel: entry((1, 1), (0, 0)),
    }
    with_root = run(
        "ts:desktop-ui",
        pair,
        tmp_path,
        "--ts-package-root",
        "ts:desktop-ui=/work/repo/desktop/ui",
    )
    assert with_root.returncode == 2
    assert "duplicate file path" in with_root.stderr
    assert not with_root.stdout

    without_root = run("ts:desktop-ui", pair, tmp_path)
    assert without_root.returncode == 2
    assert "ambiguous package directory" in without_root.stderr
    assert not without_root.stdout


def test_ambiguous_package_directory_fails_unless_explicit_root_is_given(tmp_path):
    nested_abs = "/work/repo/desktop/ui/src/desktop/ui/src/a.ts"
    data = {"total": entry((1, 1), (0, 0)), nested_abs: entry((1, 1), (0, 0))}
    ambiguous = run("ts:desktop-ui", data, tmp_path)
    assert ambiguous.returncode == 2
    assert "ambiguous package directory" in ambiguous.stderr
    assert not ambiguous.stdout

    outer = run(
        "ts:desktop-ui",
        data,
        tmp_path,
        "--ts-package-root",
        "ts:desktop-ui=/work/repo/desktop/ui",
        "--json",
    )
    assert outer.returncode == 0, outer.stderr
    assert [f["path"] for f in json.loads(outer.stdout)["components"][0]["files"]] == [
        "desktop/ui/src/desktop/ui/src/a.ts"
    ]

    inner = run(
        "ts:desktop-ui",
        data,
        tmp_path,
        "--ts-package-root",
        "ts:desktop-ui=/work/repo/desktop/ui/src/desktop/ui",
        "--json",
    )
    assert inner.returncode == 0, inner.stderr
    assert [f["path"] for f in json.loads(inner.stdout)["components"][0]["files"]] == [
        "desktop/ui/src/a.ts"
    ]

    bad_roots = [
        "ts:desktop-ui=desktop/ui",
        "ts:desktop-ui=/work/repo/desktop/electron",
        "ts:desktop-ui=/other/repo/desktop/ui",
        "ts:desktop-electron=/work/repo/desktop/electron",
    ]
    for bad in bad_roots:
        failed = run("ts:desktop-ui", data, tmp_path, "--ts-package-root", bad)
        assert failed.returncode == 2, bad
        assert "invalid coverage input" in failed.stderr, bad
        assert not failed.stdout, bad


def test_directory_keys_and_conflicting_package_roots_fail(tmp_path):
    cases = {
        "package directory key": {
            "total": entry((1, 1), (0, 0)),
            "/work/repo/desktop/ui": entry((1, 1), (0, 0)),
        },
        "source directory key": {
            "total": entry((1, 1), (0, 0)),
            "/work/repo/desktop/ui/src": entry((1, 1), (0, 0)),
        },
        "relative package directory": {
            "total": entry((1, 1), (0, 0)),
            "desktop/ui": entry((1, 1), (0, 0)),
        },
        "relative source directory": {
            "total": entry((1, 1), (0, 0)),
            "desktop/ui/src": entry((1, 1), (0, 0)),
        },
        "trailing slash": {
            "total": entry((1, 1), (0, 0)),
            "/work/repo/desktop/ui/src/a.ts/": entry((1, 1), (0, 0)),
        },
        "drive relative": {
            "total": entry((1, 1), (0, 0)),
            "C:work/desktop/ui/src/a.ts": entry((1, 1), (0, 0)),
        },
    }
    for name, data in cases.items():
        result = run("ts:desktop-ui", data, tmp_path)
        assert result.returncode == 2, name
        assert "invalid coverage input" in result.stderr, name
        assert not result.stdout, name
    conflicting = run(
        "ts:desktop-ui",
        {
            "total": entry((2, 2), (0, 0)),
            "/work/a/desktop/ui/src/a.ts": entry((1, 1), (0, 0)),
            "/work/b/desktop/ui/src/b.ts": entry((1, 1), (0, 0)),
        },
        tmp_path,
    )
    assert conflicting.returncode == 2
    assert "conflicting package directories" in conflicting.stderr
    assert not conflicting.stdout
