"""Release timing for real Node and Cargo fixtures."""

import shutil
import subprocess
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


def _without_rust_cache(monkeypatch):
    # The test room has no access to the host's compiler cache socket.
    monkeypatch.delenv("RUSTC_WRAPPER", raising=False)
    monkeypatch.delenv("CARGO_BUILD_RUSTC_WRAPPER", raising=False)


@pytest.fixture
def cargo_ready(monkeypatch):
    if not shutil.which("cargo"):
        pytest.skip("cargo is unavailable")
    _without_rust_cache(monkeypatch)


@pytest.mark.parametrize(("scenario", "expected", "retries"), CASES)
@pytest.mark.parametrize("kind", ["node", "rust"])
def test_native_release_cases(tmp_path, kind, scenario, expected, retries, monkeypatch):
    tool = "cargo" if kind == "rust" else "node"
    fixture = {"node": _node, "rust": _rust}[kind]
    if not shutil.which(tool):
        pytest.skip(f"{tool} is unavailable")
    if kind == "rust":
        _without_rust_cache(monkeypatch)
    cases = fixture_cases(scenario, 7 if scenario == "six-red" else 3)
    args, names = fixture(tmp_path, cases)
    result = run_case(tmp_path, SCRIPT, [kind, *args], names, scenario)
    check_case(tmp_path, names, scenario, expected, retries, result)


@pytest.mark.usefixtures("cargo_ready")
def test_retries_one_unnamed_doctest(tmp_path):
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


@pytest.mark.usefixtures("cargo_ready")
@pytest.mark.parametrize(
    ("target", "source", "name", "expected"),
    [
        (
            "--lib",
            '#[test] #[should_panic] fn example() { panic!("expected") }',
            "src/lib.rs::example",
            0,
        ),
        ("--lib", "#[test] #[should_panic] fn example() {}", "src/lib.rs::example", 1),
        ("--doc", '//! ```no_run\n//! panic!("must not run");\n//! ```\n', "src/lib.rs:1", 0),
        ("--doc", "//! ```no_run\n//! missing_function();\n//! ```\n", "src/lib.rs:1", 1),
    ],
    ids=("panic-pass", "panic-fail", "no-run-pass", "no-run-fail"),
)
def test_rust_modified_result(tmp_path, target, source, name, expected):
    _rust(tmp_path, [])
    (tmp_path / "src" / "lib.rs").write_text(source)
    status, times, retries = run_case(
        tmp_path, SCRIPT, ["rust", "--offline", target], [name], "unlisted"
    )
    assert status == expected
    assert times[name]["result"] == ("red" if expected else "green")
    assert not retries


@pytest.mark.usefixtures("cargo_ready")
@pytest.mark.parametrize(
    ("filters", "selected"),
    [
        (["pick"], ("pick", "pick_extra")),
        (["pick", "--", "--exact", "--nocapture", "--test-threads=1"], ("pick",)),
        (["--", "--exact", "--ignored", "dormant"], ("dormant",)),
        (["--", "--skip", "extra", "--skip=unrequested"], ("pick",)),
        (["--", "--include-ignored", "--exact", "dormant"], ("dormant",)),
        (["absent"], ()),
    ],
    ids=("substring", "exact", "ignored", "skip", "include-ignored", "absent"),
)
def test_cargo_filter_matches_native_selection(tmp_path, filters, selected):
    _rust(tmp_path, [])
    tests_dir = tmp_path / "tests"
    tests_dir.mkdir()
    tests = ("pick", "pick_extra", "unrequested", "dormant")
    (tests_dir / "target.rs").write_text(
        "\n".join(
            ("#[ignore]\n" if name == "dormant" else "")
            + f'#[test] fn {name}() {{ println!("fixture output"); '
            + "use std::{fs::OpenOptions, io::Write}; "
            + f'OpenOptions::new().create(true).append(true).open("{name}")'
            + '.unwrap().write_all(b"x").unwrap(); }'
            for name in tests
        )
    )
    args = ["--offline", "-p", "fixture", "--test", "target", *filters]
    direct = subprocess.run(
        ["cargo", "test", "--jobs", "1", *args],
        cwd=tmp_path,
        capture_output=True,
        check=False,
        timeout=90,
    )
    assert direct.returncode == 0
    assert {name for name in tests if (tmp_path / name).is_file()} == set(selected)
    for name in selected:
        assert (tmp_path / name).read_text() == "x"
        (tmp_path / name).unlink()

    names = [f"tests/target.rs::{name}" for name in selected]
    # The default libtest mode reports ignored cases without executing them.
    if "--skip" in filters:
        names.append("tests/target.rs::dormant")
    status, times, retries = run_case(tmp_path, SCRIPT, ["rust", *args], names, "unlisted")
    assert status == (0 if selected else 1)
    assert {name for name in tests if (tmp_path / name).is_file()} == set(selected)
    assert all((tmp_path / name).read_text() == "x" for name in selected)
    assert {name for name, row in times.items() if row["result"] == "green"} == {
        f"tests/target.rs::{name}" for name in selected
    }
    assert not retries


@pytest.mark.usefixtures("cargo_ready")
@pytest.mark.parametrize("target", ("--lib", "--doc"))
def test_external_cargo_manifest_keeps_relative_names(tmp_path, target):
    crate = tmp_path / "outside"
    crate.mkdir()
    _rust(crate, [])
    (crate / "src" / "lib.rs").write_text(
        "//! ```\n//! assert_eq!(2, 2);\n//! ```\n#[test] fn example() {}\n"
    )
    cwd = tmp_path / "checkout"
    cwd.mkdir()
    name = "src/lib.rs::example" if target == "--lib" else "src/lib.rs:1"
    status, times, retries = run_case(
        cwd,
        SCRIPT,
        ["rust", "--offline", "--manifest-path", str(crate / "Cargo.toml"), target],
        [name],
        "unlisted",
    )
    assert status == 0
    assert times[name]["result"] == "green"
    assert not retries
    record = (cwd / "times.json").read_text()
    assert str(crate) not in record
    assert str(Path.home()) not in record


def test_node_retry_that_runs_a_different_case_stays_red(tmp_path):
    if not shutil.which("node"):
        pytest.skip("node is unavailable")
    test_file = tmp_path / "fixture.test.cjs"
    test_file.write_text(
        """const test = require('node:test');
const fs = require('node:fs');
test('case', () => {
    fs.writeFileSync(__filename, "\\n\\nconst test = require('node:test');\\n"
        + "test('case', () => require('node:fs').writeFileSync('different', 'x'));");
    require('node:assert/strict').fail('private-fixture-value');
});
"""
    )
    name = "fixture.test.cjs:3:1"
    status, times, retries = run_case(
        tmp_path, SCRIPT, ["node", test_file.name], [name], "flaky", retry_error="crash"
    )
    assert (tmp_path / "different").read_text() == "x"
    assert status == 1
    assert times[name]["result"] == retries[0]["result"] == "red"
    assert len(retries) == 1


@pytest.mark.usefixtures("cargo_ready")
@pytest.mark.parametrize(
    ("source", "names"),
    [
        ("#[test] fn interrupted() { std::process::exit(0); }", ["src/lib.rs::interrupted"]),
        ('compile_error!("private-fixture-value");', []),
        ("", []),
    ],
    ids=("crash", "compile-error", "empty"),
)
def test_incomplete_cargo_run_stays_red(tmp_path, source, names):
    _rust(tmp_path, [])
    (tmp_path / "src" / "lib.rs").write_text(source)
    status, times, retries = run_case(
        tmp_path, SCRIPT, ["rust", "--offline", "--lib"], names, "flaky"
    )
    assert status == 1
    assert all(row["result"] == "red" and row["tries"] == 1 for row in times.values())
    assert not retries


@pytest.mark.usefixtures("cargo_ready")
def test_cargo_refuses_unsupported_libtest_option(tmp_path):
    _rust(tmp_path, [("case", False, False)])
    status, _, retries = run_case(
        tmp_path,
        SCRIPT,
        ["rust", "--offline", "--lib", "--", "--bench"],
        [],
        "unlisted",
    )
    assert status == 1
    assert not retries
    assert not (tmp_path / "case").exists()


@pytest.mark.usefixtures("cargo_ready")
@pytest.mark.parametrize("selection", (["--doc", "pick"], ["--", "--skip", "peer"]))
def test_cargo_filters_doctests_before_isolating_them(tmp_path, selection):
    _rust(tmp_path, [])
    (tmp_path / "src" / "lib.rs").write_text(
        """/// ```
/// std::fs::write("pick", "x").unwrap();
/// ```
pub fn pick() {}

/// ```
/// std::fs::write("peer", "x").unwrap();
/// ```
pub fn peer() {}
"""
    )
    args = ["--offline", *selection]
    direct = subprocess.run(
        ["cargo", "test", "--jobs", "1", *args],
        cwd=tmp_path,
        capture_output=True,
        check=False,
        timeout=90,
    )
    assert direct.returncode == 0
    assert (tmp_path / "pick").is_file()
    assert not (tmp_path / "peer").exists()
    (tmp_path / "pick").unlink()
    name = "src/lib.rs:1::pick"
    status, times, retries = run_case(tmp_path, SCRIPT, ["rust", *args], [name], "unlisted")
    assert status == 0
    assert times[name]["result"] == "green"
    assert (tmp_path / "pick").read_text() == "x"
    assert not (tmp_path / "peer").exists()
    assert not retries
