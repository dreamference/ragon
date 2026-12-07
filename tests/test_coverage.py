"""The coverage ratchet: scripts/coverage.py, tests/coverage_baseline.json and docs/dev/coverage.md.

The suite cannot measure itself (a measured run is the whole suite again, and Rust runs on the
build host), so the ratchet has two halves: these tests keep the recorded baseline honest (shape,
the generated doc, every Python module and Rust crate accounted for) and prove the comparison
fails on a drop; CI and `python scripts/coverage.py check` compare a fresh measurement with the
baseline (docs/dev/testing.md#test-coverage). Set RAGON_COVERAGE_CURRENT to a gathered report to
run that comparison here.
"""

from __future__ import annotations

import copy
import importlib.util
import json
import os
from pathlib import Path
from types import ModuleType

import pytest

ROOT = Path(__file__).resolve().parent.parent
SCRIPT = ROOT / "scripts" / "coverage.py"
BASELINE = ROOT / "tests" / "coverage_baseline.json"


def load_script() -> ModuleType:
    spec = importlib.util.spec_from_file_location("coverage_script", SCRIPT)
    assert spec is not None
    assert spec.loader is not None
    module = importlib.util.module_from_spec(spec)
    spec.loader.exec_module(module)
    return module


coverage = load_script()


def baseline() -> dict:
    return json.loads(BASELINE.read_text())


def synthetic() -> dict:
    """A small report: one Python package of 100 lines at 90 %, a Rust crate, a TypeScript package."""
    return {
        "commit": "abc",
        "date": "2026-12-07",
        "codebases": {
            "python": {
                "units": {"dreamference/a": {"files": {"dreamference/a/x.py": [90, 100, 40, 50]}}}
            },
            "rust": {
                "units": {"ragon-rs/b": {"files": {"ragon-rs/b/src/lib.rs": [200, 400, 0, 0]}}}
            },
            "typescript": {
                "units": {"desktop/ui": {"files": {"desktop/ui/src/y.ts": [60, 100, 30, 60]}}}
            },
        },
    }


def test_the_baseline_has_a_figure_for_every_code_base():
    recorded = baseline()
    assert set(recorded["codebases"]) == set(coverage.CODEBASES)
    for name, per in coverage.unit_totals(recorded).items():
        assert per[""][1] > 0, name
    assert recorded["history"], "the baseline carries its first trend row"


def test_the_baseline_names_every_rust_crate_and_both_typescript_packages():
    units = baseline()["codebases"]["rust"]["units"]
    crates = {f"ragon-rs/{p.parent.name}" for p in (ROOT / "ragon-rs").glob("*/Cargo.toml")}
    missing = sorted(c for c in crates if c not in units and c not in coverage.UNMEASURED)
    assert not missing, (
        f"crates with no coverage unit (add them to the measurement or to UNMEASURED): {missing}"
    )
    for name in ("ragon-web-rs", "ragon-code-rs", "ragon-docs-rs", "ragon-rs (launcher)"):
        assert name in units
    assert set(baseline()["codebases"]["typescript"]["units"]) == set(coverage.TS_PACKAGES)


def test_a_new_python_module_has_tests():
    """A module that is not in the baseline must be imported or patched by name in some test."""
    known = {f for u in baseline()["codebases"]["python"]["units"].values() for f in u["files"]}
    tests = "\n".join(
        p.read_text(errors="ignore")
        for p in (ROOT / "tests").rglob("*.py")
        if p.name != "test_coverage.py"
    )
    untested = []
    for path in sorted((ROOT / "dreamference").rglob("*.py")):
        rel = path.relative_to(ROOT).as_posix()
        if path.name == "__init__.py" or rel in known:
            continue
        dotted = rel.removesuffix(".py").replace("/", ".")
        if dotted not in tests and f"test_{path.stem}" not in "\n".join(
            p.name for p in (ROOT / "tests").rglob("*.py")
        ):
            untested.append(rel)
    assert not untested, (
        f"new modules no test names (add tests, then re-record the baseline): {untested}"
    )


def test_the_generated_doc_matches_the_baseline():
    text = (ROOT / "docs" / "dev" / "coverage.md").read_text()
    start = text.index(coverage.MARK_BEGIN) + len(coverage.MARK_BEGIN)
    end = text.index(coverage.MARK_END)
    assert text[start:end].strip() == coverage.render_doc(baseline()).strip(), (
        "docs/dev/coverage.md is stale: python scripts/coverage.py baseline (or trend) rewrites it"
    )


def test_the_baseline_passes_against_itself():
    assert coverage.compare(baseline(), baseline()) == []


def test_a_drop_beyond_the_tolerance_fails_and_one_inside_it_passes():
    base = synthetic()
    worse = copy.deepcopy(base)
    worse["codebases"]["python"]["units"]["dreamference/a"]["files"]["dreamference/a/x.py"] = [
        85,
        100,
        40,
        50,
    ]
    problems = coverage.compare(base, worse)
    assert any("python dreamference/a" in p for p in problems)
    assert any("python total" in p for p in problems)
    inside = copy.deepcopy(base)
    inside["codebases"]["rust"]["units"]["ragon-rs/b"]["files"]["ragon-rs/b/src/lib.rs"] = [
        199,
        400,
        0,
        0,
    ]
    assert coverage.compare(base, inside) == []


def test_a_new_module_with_no_covered_line_fails():
    base = synthetic()
    grown = copy.deepcopy(base)
    grown["codebases"]["typescript"]["units"]["desktop/ui"]["files"]["desktop/ui/src/new.ts"] = [
        0,
        20,
        0,
        4,
    ]
    assert any("new.ts" in p for p in coverage.compare(base, grown))
    covered = copy.deepcopy(base)
    covered["codebases"]["typescript"]["units"]["desktop/ui"]["files"]["desktop/ui/src/new.ts"] = [
        20,
        20,
        4,
        4,
    ]
    assert coverage.compare(base, covered) == []


def test_a_branch_drop_in_a_total_fails():
    base = synthetic()
    worse = copy.deepcopy(base)
    worse["codebases"]["typescript"]["units"]["desktop/ui"]["files"]["desktop/ui/src/y.ts"] = [
        60,
        100,
        20,
        60,
    ]
    assert any("typescript total: branches" in p for p in coverage.compare(base, worse))


def test_llvm_cov_paths_map_to_crates():
    root = "/h/work/x/src/codex-rs/ragon"
    assert coverage.rust_unit(f"{root}/src/lib.rs") == (
        "ragon-rs (launcher)",
        "ragon-rs/src/lib.rs",
    )
    assert coverage.rust_unit(f"{root}/web/src/a.rs") == ("ragon-rs/web", "ragon-rs/web/src/a.rs")
    assert coverage.rust_unit(f"{root}/web/tests/a.rs") is None
    assert coverage.rust_unit("/h/work/x/repo/ragon-docs-rs/src/a.rs") == (
        "ragon-docs-rs",
        "ragon-docs-rs/src/a.rs",
    )
    assert coverage.rust_unit("/h/work/x/repo/ragon-rs/profile/src/a.rs") == (
        "ragon-rs/profile",
        "ragon-rs/profile/src/a.rs",
    )
    assert coverage.rust_unit("/h/.cargo/registry/src/a.rs") is None


@pytest.mark.skipif(
    not os.environ.get("RAGON_COVERAGE_CURRENT"), reason="a fresh measurement is compared in CI"
)
def test_a_fresh_measurement_has_not_fallen_below_the_baseline():
    current = json.loads(Path(os.environ["RAGON_COVERAGE_CURRENT"]).read_text())
    assert coverage.compare(baseline(), current) == []


def test_a_unit_or_code_base_the_run_did_not_measure_is_not_compared():
    base = synthetic()
    partial = copy.deepcopy(base)
    del partial["codebases"]["python"]
    del partial["codebases"]["rust"]
    assert coverage.compare(base, partial) == []
    assert coverage.compare(base, {"codebases": {}}) == []


def test_a_unit_that_lost_every_line_fails():
    base = synthetic()
    gone = copy.deepcopy(base)
    gone["codebases"]["python"]["units"]["dreamference/a"]["files"]["dreamference/a/x.py"] = [
        0,
        0,
        0,
        0,
    ]
    assert any("python dreamference/a" in p for p in coverage.compare(base, gone))


def test_a_standalone_crate_run_keeps_only_its_own_files():
    report = {
        "data": [
            {
                "files": [
                    {
                        "filename": "/w/repo/ragon-web-rs/src/a.rs",
                        "summary": {"lines": {"count": 10, "covered": 9}},
                    },
                    {
                        "filename": "/w/repo/ragon-rs/airgapped/src/b.rs",
                        "summary": {"lines": {"count": 10, "covered": 1}},
                    },
                ]
            }
        ]
    }
    units = coverage.rust_files([("ragon-web-rs", report)])
    assert set(units) == {"ragon-web-rs"}
    assert set(coverage.rust_files([(None, report)])) == {"ragon-web-rs", "ragon-rs/airgapped"}
    assert coverage.rust_unit("/w/src/codex-rs/ragon/build.rs") == (
        "ragon-rs (launcher)",
        "ragon-rs/build.rs",
    )


def test_the_dev_extra_pins_the_coverage_tools():
    setup = (ROOT / "setup.py").read_text()
    assert "pytest-cov==" in setup
    assert "coverage==" in setup


def test_a_trend_row_leaves_out_a_code_base_the_run_measured_in_part():
    base = synthetic()
    base["codebases"]["rust"]["units"]["ragon-rs/c"] = {
        "files": {"ragon-rs/c/src/lib.rs": [10, 10, 0, 0]}
    }
    partial = synthetic()
    row = coverage.history_row(partial, base)
    assert set(row["lines"]) == {"python", "typescript"}
    assert set(coverage.history_row(base, base)["lines"]) == set(coverage.CODEBASES)
    assert set(coverage.history_row(partial)["lines"]) == set(coverage.CODEBASES)
