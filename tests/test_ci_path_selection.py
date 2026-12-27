"""Exercise the hosted selector with single-file comparisons and verify its release callers."""

from __future__ import annotations

import json
import subprocess
from pathlib import Path
from unittest.mock import patch

import pytest
import yaml

WORKFLOWS = Path(__file__).resolve().parents[1] / ".github/workflows"
SELECTOR = "amd-linux-platform"


def jobs(workflow: str) -> dict:
    return yaml.safe_load((WORKFLOWS / f"{workflow}.yml").read_text())["jobs"]


@pytest.mark.parametrize(
    ("workflow", "filename"),
    [
        ("launcher-macos", "dreamference/node/service_key.py"),
        ("launcher-macos", ".gitmodules"),
        ("launcher-macos", "dreamference/runner/__init__.py"),
        ("desk-macos", ".cargo/config.toml"),
        ("desk-macos", "ragon-rs/.cargo/config"),
        ("desk-macos", "desktop/ui/src/desk.ts"),
        ("rel11-windows-sidecars", "ragon-rs/supervisor/Cargo.toml"),
        ("rel11-windows-sidecars", "ragon-rs/search-service/src/lib.rs"),
        ("rust-lint", "ragon-docs-rs/eval/rustpdf/Cargo.lock"),
        ("rust-lint", "ragon-rs/airgapped/src/lib.rs"),
        ("search-service-conformance", "tests/conftest.py"),
        ("search-service-conformance", "tests/data/sidecar_conformance/cases.json"),
        (SELECTOR, "scripts/amd_linux_release_check.ids"),
        (SELECTOR, "install.sh"),
        ("desk-macos", "codex-patches/Cargo.lock"),
    ],
)
def test_dependency_selects_run(workflow, filename, tmp_path, monkeypatch):
    if workflow != SELECTOR:
        select = jobs(workflow)["select"]
        assert select["uses"] == f"./.github/workflows/{SELECTOR}.yml"
        assert select["with"]["selector_only"] is True
        assert set(select["with"]) <= {"selector_only", "full"}
    assert selected(filename, tmp_path, monkeypatch) == "run=true"


def selected(filename, tmp_path, monkeypatch, *, full=False, previous=None):
    step = jobs(SELECTOR)["select"]["steps"][0]
    output = tmp_path / "output"
    for key, value in {
        "FULL": str(full).lower(),
        "BASE": "a" * 40,
        "HEAD": "b" * 40,
        "GITHUB_EVENT_NAME": "pull_request",
        "GITHUB_REPOSITORY": "example/project",
        "GITHUB_OUTPUT": str(output),
    }.items():
        monkeypatch.setenv(key, value)
    file = {"filename": filename}
    if previous:
        file["previous_filename"] = previous
    response = json.dumps({"status": "ahead", "files": [file]})
    with patch("subprocess.run", return_value=subprocess.CompletedProcess([], 0, response)):
        exec(step["run"], {})
    return output.read_text().strip()


@pytest.mark.parametrize(
    ("full", "previous", "expected"),
    [(False, None, "false"), (True, None, "true"), (False, ".cargo/config.toml", "true")],
)
def test_docs_only_rename_and_full_run(full, previous, expected, tmp_path, monkeypatch):
    assert (
        selected("docs/compare/ollama.md", tmp_path, monkeypatch, full=full, previous=previous)
        == f"run={expected}"
    )


def test_nightly_requires_native_results_on_its_tip():
    nightly = jobs("release-dry-run")
    for name in ("desk-macos", "launcher-macos"):
        assert nightly[name]["uses"] == f"./.github/workflows/{name}.yml"
        assert nightly[name]["with"]["full"] is True
        assert "inputs.full" in jobs(name)["select"]["with"]["full"]
        assert name in nightly["suites"]["needs"]
    assert "inputs.full ||" in jobs("launcher-macos")["launcher"]["if"]
    assert "build" in nightly["suites"]["needs"]
    assert nightly["build"]["uses"].endswith("/release-build.yml")
    assert jobs("release-build")["windows"]["uses"].endswith("/windows.yml")
    step = next(s for s in jobs("windows")["tools"]["steps"] if "nightly gate" in s.get("name", ""))
    assert "'Release dry run'" in step["if"]
    assert "x86_64-pc-windows-msvc" in step["if"]
    for crate in jobs("rel11-windows-sidecars")["sidecars"]["env"]["SIDECAR_CRATES"].split():
        assert Path(crate).name in step["run"].replace(";", " ").split()
    assert (
        'cargo test --release --no-fail-fast --manifest-path "ragon-rs/$crate/Cargo.toml"'
        in step["run"]
    )


def test_the_windows_sidecar_workflow_runs_every_test_of_the_forge_crate():
    # Bug #4296: a list of `--test` names left the unit tests and new files out of CI.
    runs = [
        line.strip()
        for step in jobs("windows-sidecars")["programs"]["steps"]
        for line in step.get("run", "").splitlines()
        if "cargo test" in line and "forge/windows/ragon-forge/Cargo.toml" in line
    ]
    assert len(runs) == 1, runs
    picked = {"--test", "--tests", "--lib", "--bin", "--bins", "--"}
    assert not picked & set(runs[0].split()), runs[0]
