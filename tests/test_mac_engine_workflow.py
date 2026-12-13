"""The release workflow's Mac engine job: it builds, signs and lists the Mac node's engine tarball.

The workflow is read, never run (docs/dev/macos-signing.md has what is not verified without a Mac
runner, the engine token and the Apple secrets).
"""

from __future__ import annotations

import re
from pathlib import Path

import yaml

ROOT = Path(__file__).resolve().parent.parent
WORKFLOWS = ROOT / ".github" / "workflows"


def load(name: str) -> dict:
    data = yaml.safe_load((WORKFLOWS / name).read_text())
    assert isinstance(data, dict)
    return data


def steps() -> list[dict]:
    return load("mac-engine.yml")["jobs"]["build"]["steps"]


def step(title: str) -> dict:
    return next(s for s in steps() if s.get("name") == title)


def test_the_release_build_calls_the_engine_job_with_the_version_runner_and_sign():
    job = load("release-build.yml")["jobs"]["mac-engine"]
    assert job["uses"] == "./.github/workflows/mac-engine.yml"
    assert job["with"] == {
        "version": "${{ inputs.version }}",
        "macos_runner": "${{ inputs.macos_runner }}",
        "engine_ref": "${{ inputs.engine_ref }}",
        "sign": "${{ inputs.sign }}",
    }
    assert "inputs.build_mac_engine" in job["if"]
    inputs = load("release-build.yml")[True]["workflow_call"]["inputs"]
    assert inputs["build_mac_engine"]["default"] is True
    assert inputs["engine_ref"]["default"] == ""


def test_the_engine_is_the_pinned_submodule_commit_fetched_with_a_read_token():
    token = step("Engine read token")
    assert "git ls-tree HEAD ragon-engine" in token["run"]
    assert token["env"]["ENGINE_TOKEN"] == "${{ secrets.RAGON_ENGINE_READ_TOKEN }}"
    checkout = step("Check out the engine")
    assert checkout["with"]["repository"] == "dreamference/ragon-engine"
    assert checkout["with"]["token"] == "${{ secrets.RAGON_ENGINE_READ_TOKEN }}"
    assert checkout["with"]["ref"] == "${{ steps.engine.outputs.ref }}"
    # A release without the token fails; a dry run warns and builds nothing.
    assert re.search(r'"\$SIGN" == "true" \]\]; then\s+echo "::error::', token["run"])
    assert "::warning::" in token["run"] and "build=false" in token["run"]


def test_the_read_token_is_passed_on_every_workflow_call_hop():
    # A called workflow sees a repository secret only when its caller names it: without these the
    # release fails "not set" with the secret in place.
    passed = {"RAGON_ENGINE_READ_TOKEN": "${{ secrets.RAGON_ENGINE_READ_TOKEN }}"}
    for called in ("mac-engine.yml", "release-build.yml"):
        declared = load(called)[True]["workflow_call"]["secrets"]["RAGON_ENGINE_READ_TOKEN"]
        assert declared["required"] is False
    assert load("release-build.yml")["jobs"]["mac-engine"]["secrets"] == passed
    assert load("release.yml")["jobs"]["build"]["secrets"] == passed
    # The dry run stays secret-free (test_release_dry_run.py): it warns and builds no tarball.
    assert "secrets" not in load("release-dry-run.yml")["jobs"]["build"]


def test_the_build_is_metal_ninja_and_the_tarball_script_then_signing_and_notary():
    names = [str(s.get("name", s.get("uses", ""))) for s in steps()]
    assert names.index("Apple signing") < names.index("Import the Developer ID")
    assert names.index("Import the Developer ID") < names.index("Build and pack the engine")
    assert names.index("Build and pack the engine") < names.index("Notarise the engine")
    assert names[-1] == "Remove the Developer ID"
    build = step("Build and pack the engine")
    assert build["env"]["CMAKE_GENERATOR"] == "Ninja"
    assert "scripts/mac_engine_tarball.py build --engine-src engine-src" in build["run"]
    tools = step("Build tools")["run"]
    for formula in ("ninja", "cmake", "nlohmann-json", "pcre2", "icu4c"):
        assert formula in tools


def test_only_the_tarball_is_uploaded_so_sha256sums_lists_it():
    upload = next(
        s for s in steps() if str(s.get("uses", "")).startswith("actions/upload-artifact")
    )
    assert upload["with"]["path"] == "dist/ragon-engine-macos-arm64-*.tar.gz"
    assert upload["with"]["if-no-files-found"] == "error"
    # release.yml sums every file the builds upload.
    assert "find artifacts -type f" in (WORKFLOWS / "release.yml").read_text()


def test_the_job_is_codeowned():
    owners = (ROOT / ".github" / "apps" / "CODEOWNERS").read_text()
    assert "/.github/workflows/mac-engine.yml" in owners


def test_the_release_environment_is_asked_for_only_when_signing_is():
    data = load("mac-engine.yml")
    assert data["jobs"]["build"]["environment"] == "${{ inputs.sign && 'release' || '' }}"
    sign = data[True]["workflow_call"]["inputs"]["sign"]
    assert sign["type"] == "boolean" and sign["default"] is False


def test_a_signed_build_without_a_version_fails():
    run = step("Build and pack the engine")["run"]
    assert '"$SIGN" == "true" && -z "$INPUT_VERSION"' in run
    assert step("Build and pack the engine")["env"]["SIGN"] == "${{ inputs.sign }}"
