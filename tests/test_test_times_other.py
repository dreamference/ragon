"""Release timing for real Node and Cargo fixtures."""

import shutil
from pathlib import Path

import pytest
from test_test_times import CASES, check_case, fixture_cases, run_case

SCRIPT = Path(__file__).resolve().parents[1] / "scripts" / "test_times_other.py"


def _node(tmp_path, cases):
    source = [
        "const test = require('node:test');",
        "const assert = require('node:assert/strict');",
        "const fs = require('node:fs');",
        "function exercise(name, fails, always) {",
        "  const before = fs.existsSync(name);",
        "  fs.appendFileSync(name, 'x');",
        "  assert.ok(!fails || (before && !always), 'private-fixture-value');",
        "}",
    ]
    names = []
    for case, fails, always in cases:
        names.append(f"fixture.test.cjs:{len(source) + 1}:1")
        fail, repeat = str(fails).lower(), str(always).lower()
        source.append(f"test('{case}', () => exercise('{case}', {fail}, {repeat}));")
    (tmp_path / "fixture.test.cjs").write_text("\n".join(source))
    return ["fixture.test.cjs"], names


def _rust(tmp_path, cases):
    (tmp_path / "Cargo.toml").write_text(
        '[package]\nname = "fixture"\nversion = "0.1.0"\nedition = "2021"\n'
    )
    folder = tmp_path / "src"
    folder.mkdir()
    source = [
        "#[cfg(test)]",
        "fn exercise(name: &str, fails: bool, always: bool) {",
        "    use std::{fs::OpenOptions, io::Write, path::Path};",
        "    let before = Path::new(name).exists();",
        "    let mut out = OpenOptions::new().create(true).append(true).open(name).unwrap();",
        '    out.write_all(b"x").unwrap();',
        '    assert!(!fails || (before && !always), "private-fixture-value");',
        "}",
    ]
    for case, fails, always in cases:
        source += [
            "#[test]",
            f'fn {case}() {{ exercise("{case}", {str(fails).lower()}, {str(always).lower()}); }}',
        ]
    (folder / "lib.rs").write_text("\n".join(source))
    return ["--offline", "--lib"], [f"src/lib.rs::{case}" for case, _, _ in cases]


@pytest.mark.parametrize(("scenario", "expected", "retries"), CASES)
@pytest.mark.parametrize(
    ("kind", "tool"),
    [
        ("node", "node"),
        ("rust", "cargo"),
    ],
)
def test_native_release_cases(tmp_path, kind, tool, scenario, expected, retries):
    fixture = {"node": _node, "rust": _rust}[kind]
    if not shutil.which(tool):
        pytest.skip(f"{tool} is unavailable")
    cases = fixture_cases(scenario, 7 if scenario == "six-red" else 3)
    args, names = fixture(tmp_path, cases)
    result = run_case(tmp_path, SCRIPT, [kind, *args], names, scenario)
    check_case(tmp_path, names, scenario, expected, retries, result)


def test_retries_one_unnamed_doctest(tmp_path):
    if not shutil.which("cargo"):
        pytest.skip("cargo is unavailable")
    _rust(tmp_path, [])
    (tmp_path / "src" / "lib.rs").write_text(
        """//! ```
//! use std::{fs::OpenOptions, io::Write, path::Path};
//! let before = Path::new("case_0").exists();
//! OpenOptions::new().create(true).append(true).open("case_0").unwrap().write_all(b"x").unwrap();
//! assert!(before, "private-fixture-value");
//! ```
//!
//! ```
//! use std::{fs::OpenOptions, io::Write};
//! OpenOptions::new().create(true).append(true).open("case_1").unwrap().write_all(b"x").unwrap();
//! ```
""",
    )
    names = ["src/lib.rs:1", "src/lib.rs:8"]
    result = run_case(tmp_path, SCRIPT, ["rust", "--offline"], names, "flaky")
    check_case(tmp_path, names, "flaky", 0, 1, result)
