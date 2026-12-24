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


def test_source_subdirectories_and_out_of_scope_keys_fail(tmp_path):
    full = entry((100, 100), (1, 1))
    ui_cases = {
        "relative source subdirectory": ("desktop/ui/src/admin", "outside TypeScript file scope"),
        "absolute source subdirectory": (
            "/work/repo/desktop/ui/src/admin",
            "outside TypeScript file scope",
        ),
        "nested package directory": (
            "/work/repo/desktop/ui/src/desktop/ui",
            "outside TypeScript file scope",
        ),
        "relative nested package directory": (
            "desktop/ui/src/desktop/ui",
            "outside TypeScript file scope",
        ),
        "nested source directory": (
            "/work/repo/desktop/ui/src/desktop/ui/src",
            "outside TypeScript file scope",
        ),
        "relative nested source directory": (
            "desktop/ui/src/desktop/ui/src",
            "outside TypeScript file scope",
        ),
        "package root ts config outside src": (
            "desktop/ui/vite.config.ts",
            "outside desktop/ui/src",
        ),
        "absolute package root ts config outside src": (
            "/work/repo/desktop/ui/vite.config.ts",
            "outside desktop/ui/src",
        ),
        "non-ts file in source tree": (
            "/work/repo/desktop/ui/src/admin/admin.css",
            "outside TypeScript file scope",
        ),
        "dotfile named like ts suffix": ("desktop/ui/src/.ts", "outside TypeScript file scope"),
        "excluded generated protocol file": (
            "/work/repo/desktop/ui/src/protocol/v2/Thread.ts",
            "excluded from TypeScript coverage",
        ),
        "excluded ui test file": (
            "/work/repo/desktop/ui/src/App.test.tsx",
            "excluded from TypeScript coverage",
        ),
    }
    for name, (key, reason) in ui_cases.items():
        result = run("ts:desktop-ui", {"total": full, key: full}, tmp_path)
        assert result.returncode == 2, name
        assert "invalid coverage input" in result.stderr, name
        assert reason in result.stderr, (name, result.stderr)
        assert not result.stdout, name

    electron_cases = {
        "electron source subdirectory": (
            "desktop/electron/src/fixtures",
            "outside TypeScript file scope",
        ),
        "electron tsx outside ts-only scope": (
            "/work/repo/desktop/electron/src/View.tsx",
            "outside TypeScript file scope",
        ),
        "electron excluded test file": (
            "/work/repo/desktop/electron/src/main.test.ts",
            "excluded from TypeScript coverage",
        ),
    }
    for name, (key, reason) in electron_cases.items():
        result = run("ts:desktop-electron", {"total": full, key: full}, tmp_path)
        assert result.returncode == 2, name
        assert "invalid coverage input" in result.stderr, name
        assert reason in result.stderr, (name, result.stderr)
        assert not result.stdout, name

    valid_ui = {
        "total": entry((2, 2), (2, 2)),
        "/work/repo/desktop/ui/src/admin/AdminRoot.tsx": entry((1, 1), (1, 1)),
        "/work/repo/desktop/ui/src/protocol.ts": entry((1, 1), (1, 1)),
    }
    ok_ui = run("ts:desktop-ui", valid_ui, tmp_path, "--json")
    assert ok_ui.returncode == 0, ok_ui.stderr
    assert [f["path"] for f in json.loads(ok_ui.stdout)["components"][0]["files"]] == [
        "desktop/ui/src/admin/AdminRoot.tsx",
        "desktop/ui/src/protocol.ts",
    ]
    valid_electron = {
        "total": entry((1, 1), (1, 1)),
        "/work/repo/desktop/electron/src/fixtures/helper.ts": entry((1, 1), (1, 1)),
    }
    assert run("ts:desktop-electron", valid_electron, tmp_path).returncode == 0


def test_file_and_ancestor_directory_collisions_fail(tmp_path):
    parent = entry((100, 100), (1, 1))
    child = entry((1, 1), (1, 1))
    combined = entry((101, 101), (2, 2))
    cases = {
        "absolute direct parent and child": {
            "total": combined,
            "/work/repo/desktop/ui/src/components.ts": parent,
            "/work/repo/desktop/ui/src/components.ts/a.ts": child,
        },
        "relative direct parent and child": {
            "total": combined,
            "desktop/ui/src/components.ts": parent,
            "desktop/ui/src/components.ts/a.ts": child,
        },
        "deep descendant before absolute ancestor": {
            "total": combined,
            "desktop/ui/src/components.ts/sub/a.ts": child,
            "/work/repo/desktop/ui/src/components.ts": parent,
        },
        "windows mixed-slash parent and child": {
            "total": combined,
            "C:\\work\\repo\\desktop\\ui\\src\\components.tsx": parent,
            "C:/work/repo/desktop/ui/src/components.tsx/a.ts": child,
        },
    }
    for name, data in cases.items():
        result = run("ts:desktop-ui", data, tmp_path)
        assert result.returncode == 2, name
        assert "ancestor directory" in result.stderr, name
        assert not result.stdout, name

    siblings = {
        "total": entry((3, 3), (3, 3)),
        "/work/repo/desktop/ui/src/admin.ts": entry((1, 1), (1, 1)),
        "/work/repo/desktop/ui/src/admin/a.ts": entry((1, 1), (1, 1)),
        "/work/repo/desktop/ui/src/admin.tsx": entry((1, 1), (1, 1)),
    }
    ok = run("ts:desktop-ui", siblings, tmp_path, "--json")
    assert ok.returncode == 0, ok.stderr
    assert [f["path"] for f in json.loads(ok.stdout)["components"][0]["files"]] == [
        "desktop/ui/src/admin.ts",
        "desktop/ui/src/admin/a.ts",
        "desktop/ui/src/admin.tsx",
    ]


# ESC, CR, LF, C1 CSI, line separator and bidi override.
HOSTILE: Final = "\x1b[2J\r\n::error::forged\x9b\u2028\u202e"
ESCAPED: Final = "\\x1b[2J\\r\\n::error::forged\\x9b\\u2028\\u202e"


def assert_inert(result: subprocess.CompletedProcess, reason: str) -> None:
    """Exit 2 with one printable stderr line that still names the offending key."""
    assert result.returncode == 2
    assert not result.stdout
    assert result.stderr.endswith("\n")
    assert result.stderr[:-1].isprintable(), repr(result.stderr)
    assert reason in result.stderr
    assert ESCAPED in result.stderr


def test_report_keys_cannot_forge_diagnostic_lines(tmp_path):
    ui = "/work/x/desktop/ui"
    zero = entry((0, 0), (0, 0))
    cases = {
        "is outside": [f"/elsewhere/{HOSTILE}.ts"],
        "is outside desktop/ui/src": [f"desktop/ui/{HOSTILE}.ts"],
        "file scope": [f"{ui}/src/{HOSTILE}.js"],
        "is excluded": [f"{ui}/src/{HOSTILE}.test.ts"],
        "ancestor directory": [f"{ui}/src/{HOSTILE}.ts", f"{ui}/src/{HOSTILE}.ts/a.ts"],
    }
    for reason, keys in cases.items():
        data = {"total": zero, **dict.fromkeys(keys, zero)}
        assert_inert(run("ts:desktop-ui", data, tmp_path), reason)
    data = {"total": zero, f"{ui}/src/{HOSTILE}.ts": {"lines": metric(0, 0)}}
    assert_inert(run("ts:desktop-ui", data, tmp_path), "missing branches metric")


def test_python_report_keys_cannot_forge_diagnostic_lines(tmp_path):
    summary = {"num_statements": 1, "covered_lines": 2}
    data = {
        "meta": {"branch_coverage": False},
        "files": {f"dreamference/config/{HOSTILE}.py": {"summary": summary}},
    }
    path = tmp_path / "python.json"
    path.write_text(json.dumps(data))
    result = subprocess.run(
        [sys.executable, SCRIPT, "table", "--python-json", str(path)],
        capture_output=True,
        text=True,
    )
    assert_inert(result, "covered count exceeds total")


def test_the_recorded_run_shows_both_packages():
    """`tests/coverage/typescript_*.json`: a green `vitest run --coverage` of each package."""
    recorded = ROOT / "tests/coverage"
    command = [sys.executable, SCRIPT, "table"]
    for name in ("electron", "ui"):
        command += ["--ts-json", f"ts:desktop-{name}={recorded / f'typescript_{name}.json'}"]
    table = subprocess.check_output(command, text=True, cwd=ROOT).splitlines()
    assert table[0].split("\t")[3] == "Branches (covered/total)"
    rows = {line.split("\t")[0]: line.split("\t") for line in table[1:]}
    for name in ("ts:desktop-electron", "ts:desktop-ui"):
        files, lines, branches = rows[name][1:4]
        assert int(files) > 0
        assert "%" in lines and "%" in branches, rows[name]
