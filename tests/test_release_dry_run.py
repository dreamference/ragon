"""The nightly release dry run (release-dry-run.yml) and the build workflow it shares with release.yml.

The workflows are read, never run: their shape is asserted. What matters is that the dry run runs
the release's own build and test jobs (one file, release-build.yml, called by both, so the two cannot
drift) and that nothing in it can tag, sign with the release key or publish.
"""

from __future__ import annotations

import hashlib
import json
import os
import re
import shutil
import ssl
import stat
import subprocess
import sys
import threading
import tomllib
import urllib.request
from pathlib import Path
from typing import Any, Final

import pytest
import yaml

ROOT: Final = Path(__file__).resolve().parent.parent
WORKFLOWS: Final = ROOT / ".github" / "workflows"
BUILD_JOBS: Final = {
    "test",
    "release-note-sources",
    "release-note-row",
    "messengers-e2e",
    "python-dist",
    "python-node-wheel",
    "desktop",
    "desk-bundles",
    "ragon",
    "ragon-crates",
    "web-account-e2e",
    "matrix-bridge",
    "windows",
    "ragon-clients",
    "mac-engine",
    "desktop-mac",
    "desktop-stop-revert-mac",
    "desktop-stop-revert-windows",
    "desktop-remote-awake",
    "ide-extension",
    "required-jobs",
}
PUBLISHING: Final = (
    "gh release",
    "git tag",
    "git push",
    "RELEASE_SIGNING_KEY",
    "ssh-keygen",
    "ovsx",
    "OVSX_PAT",
    "VSCE_PAT",
)


def workflow(name: str) -> dict[Any, Any]:
    data = yaml.safe_load((WORKFLOWS / name).read_text(encoding="utf-8"))
    assert isinstance(data, dict)
    return data


def trigger(data: dict[Any, Any]) -> dict[str, Any]:
    # PyYAML reads the bare key `on` as True.
    value = data.get("on", data.get(True))
    assert isinstance(value, dict)
    return value


def granted(data: dict[Any, Any]) -> list[dict[str, str]]:
    """Every permissions block in a workflow: the top level's and each job's."""
    blocks = [data.get("permissions", {})]
    blocks += [job.get("permissions", {}) for job in data["jobs"].values()]
    return blocks


def test_workflow_conditions_use_the_caller_event() -> None:
    # Reusable workflows inherit github.event_name from the caller.
    comparison = re.compile(
        r"""github\.event_name\s*==\s*['"]workflow_call['"]|"""
        r"""['"]workflow_call['"]\s*==\s*github\.event_name""",
        re.IGNORECASE,
    )
    for path in sorted(WORKFLOWS.iterdir()):
        if path.suffix not in {".yaml", ".yml"}:
            continue
        for job_id, job in workflow(path.name)["jobs"].items():
            for node in [job, *job.get("steps", [])]:
                condition = str(node.get("if", ""))
                assert not comparison.search(condition), f"{path.name} / {job_id}: {condition}"


def test_the_release_keeps_only_its_own_jobs_and_calls_the_shared_build() -> None:
    jobs = workflow("release.yml")["jobs"]
    assert set(jobs) == {
        "reject-promoted-prerelease",
        "promote",
        "validate",
        "mac-clients",
        "advisor-program",
        "build",
        "suites",
        "release",
        "open-vsx",
        "previous-package-release",
        "package-channels",
        "winget",
        "jetbrains-marketplace",
    }
    # Marketplace versions are permanent: the upload follows the published release.
    assert jobs["jetbrains-marketplace"]["needs"] == ["release"]
    assert jobs["jetbrains-marketplace"]["uses"] == "./.github/workflows/jetbrains-plugin.yml"
    assert jobs["jetbrains-marketplace"]["with"]["upload"] is True
    assert jobs["build"]["uses"] == "./.github/workflows/release-build.yml"
    assert jobs["release"]["needs"] == [
        "validate",
        "build",
        "mac-clients",
        "advisor-program",
        "suites",
    ]
    assert "needs.build.result == 'success'" in jobs["release"]["if"]
    # Every input the release dispatch takes for its builds reaches the shared workflow.
    inputs = trigger(workflow("release.yml"))["workflow_dispatch"]["inputs"]
    passed = jobs["build"]["with"]
    # mac_clients goes to the mac-clients job, whose lists then reach the build.
    for name in set(inputs) - {
        "prerelease",
        "draft",
        "generated_notes",
        "allow_fewer_assets",
        "mac_clients",
        "winget_refresh",  # builds nothing: it skips the builds and runs the winget job alone
    }:
        assert passed[name] == f"${{{{ inputs.{name} }}}}", name


def test_a_hand_started_release_requests_the_sandbox_and_egress_proofs() -> None:
    build = workflow("release.yml")["jobs"]["build"]
    assert build["uses"] == "./.github/workflows/release-build.yml"
    for proof in (
        "check_no_codex_signin",
        "check_airgapped_sandbox_network",
        "check_sandbox_host_sockets",
        "audit_egress",
    ):
        assert build["with"].get(proof) is True, proof


@pytest.mark.skipif(sys.platform == "win32", reason="runs a step of an Ubuntu job")
def test_a_release_that_builds_the_agent_without_the_desktop_app_is_refused_first() -> None:
    # The release check suites always download the packaged app when the agent is built.
    jobs = workflow("release.yml")["jobs"]
    step = jobs["validate"]["steps"][0]
    assert step["env"] == {
        "BUILD_RAGON": "${{ inputs.build_ragon }}",
        "BUILD_DESKTOP": "${{ inputs.build_desktop }}",
    }
    for name in ("build", "suites", "release"):
        assert "validate" in jobs[name]["needs"]
    for ragon, desktop, code in (
        ("true", "true", 0),
        ("false", "false", 0),
        ("false", "true", 0),
        ("true", "false", 1),
    ):
        done = subprocess.run(
            ["bash", "-e", "-c", step["run"]],
            env={"PATH": "/usr/bin:/bin", "BUILD_RAGON": ragon, "BUILD_DESKTOP": desktop},
            capture_output=True,
            text=True,
            check=False,
            timeout=60,
        )
        assert done.returncode == code, (ragon, desktop)
        assert done.stdout.count("::error::") == code


def test_the_extension_reaches_the_marketplaces_only_after_a_published_release() -> None:
    # Row I11 of specs/DREAMFERENCE_RAGON_IDE_EXTENSION.md: the upload runs after `release`, never
    # for a draft or a pre-release, and from the run's own .vsix; the shared build never asks for it.
    jobs = workflow("release.yml")["jobs"]
    upload = jobs["open-vsx"]
    assert upload["needs"] == ["release"]
    assert upload["uses"] == "./.github/workflows/ide-extension.yml"
    assert upload["with"]["publish"] is True
    for condition in (
        "inputs.build_ide_extension",
        "needs.release.result == 'success'",
        "!inputs.draft",
        "!inputs.prerelease",
    ):
        assert condition in upload["if"], condition
    assert upload["secrets"] == {
        "OVSX_PAT": "${{ secrets.OVSX_PAT }}",
        "VSCE_PAT": "${{ secrets.VSCE_PAT }}",
    }
    release_inputs = trigger(workflow("release.yml"))["workflow_dispatch"]["inputs"]
    build_inputs = trigger(workflow("release-build.yml"))["workflow_call"]["inputs"]
    assert release_inputs["build_ide_extension"]["default"] is False
    assert build_inputs["build_ide_extension"]["default"] is False
    build = workflow("release-build.yml")["jobs"]["ide-extension"]
    assert build["uses"] == "./.github/workflows/ide-extension.yml"
    assert "inputs.build_ide_extension" in build["if"]
    assert "publish" not in build["with"] and "secrets" not in build
    ide_workflow = workflow("ide-extension.yml")
    assert trigger(ide_workflow)["workflow_call"]["secrets"]["VSCE_PAT"] == {"required": False}
    dispatch_inputs = trigger(ide_workflow)["workflow_dispatch"]["inputs"]
    assert set(dispatch_inputs) == {"version", "publish", "artifact_run_id"}
    extension = ide_workflow["jobs"]
    assert extension["vsix"]["if"] == "${{ !inputs.publish }}"
    assert "environment" not in extension["vsix"]
    assert extension["open-vsx"]["if"] == "${{ inputs.publish }}"
    assert extension["open-vsx"]["environment"] == "release"
    assert "uses: actions/download-artifact" in (WORKFLOWS / "ide-extension.yml").read_text(
        encoding="utf-8"
    )
    # One asset name in the script that packs it, the workflow that uploads it and the command that
    # downloads it (`ragon ide install`), and one extension id in the manifest and that command.
    root = WORKFLOWS.parent.parent
    assert 'out="ragon-vscode-$version.vsix"' in (
        root / "ide" / "vscode" / "scripts" / "package.sh"
    ).read_text(encoding="utf-8")
    assert "ragon-vscode-$VERSION.vsix" in (WORKFLOWS / "ide-extension.yml").read_text(
        encoding="utf-8"
    )
    installer = (root / "ragon-rs" / "src" / "ide_install.rs").read_text(encoding="utf-8")
    assert 'format!("ragon-vscode-{}.vsix"' in installer
    manifest = json.loads((root / "ide" / "vscode" / "package.json").read_text(encoding="utf-8"))
    assert f'EXTENSION_ID: &str = "{manifest["publisher"]}.{manifest["name"]}";' in installer


def _run_marketplace_upload(tmp_path: Path, token: str) -> subprocess.CompletedProcess[str]:
    steps = workflow("ide-extension.yml")["jobs"]["open-vsx"]["steps"]
    upload = next(
        step for step in steps if step.get("name") == "Upload to Visual Studio Marketplace"
    )
    assert upload["env"] == {
        "VSCE_PAT": "${{ secrets.VSCE_PAT }}",
        "VERSION": "${{ inputs.version }}",
    }
    working_directory = tmp_path / upload["working-directory"]
    publisher = working_directory / "node_modules" / ".bin" / "vsce"
    publisher.parent.mkdir(parents=True)
    publisher.write_text(
        '#!/bin/sh\nprintf "%s\\n" "$@" > "$GITHUB_WORKSPACE/publish-args"\n'
        '[ "$VSCE_PAT" = fixture-only ] && [ -f "$3" ]\n',
        encoding="utf-8",
    )
    publisher.chmod(publisher.stat().st_mode | stat.S_IEXEC)
    artifact = tmp_path / "ragon-vscode" / "ragon-vscode-0.9.12.vsix"
    artifact.parent.mkdir()
    artifact.write_bytes(b"fixture VSIX")
    return subprocess.run(
        ["bash", "-e", "-c", upload["run"]],
        cwd=working_directory,
        env={
            "GITHUB_WORKSPACE": str(tmp_path),
            "PATH": os.defpath,
            "VERSION": "0.9.12",
            "VSCE_PAT": token,
        },
        capture_output=True,
        text=True,
        check=False,
    )


@pytest.mark.skipif(sys.platform == "win32", reason="runs a step of an Ubuntu job")
def test_visual_studio_marketplace_uploads_the_release_vsix_with_token(tmp_path: Path) -> None:
    result = _run_marketplace_upload(tmp_path, "fixture-only")
    assert result.returncode == 0, result.stderr
    said = (tmp_path / "publish-args").read_text(encoding="utf-8").replace("\\", "/")
    assert said.splitlines() == [
        "publish",
        "--packagePath",
        (tmp_path / "ragon-vscode" / "ragon-vscode-0.9.12.vsix").as_posix(),
        "--skip-duplicate",
    ]


@pytest.mark.skipif(sys.platform == "win32", reason="runs a step of an Ubuntu job")
def test_visual_studio_marketplace_skips_without_token(tmp_path: Path) -> None:
    result = _run_marketplace_upload(tmp_path, "")
    assert result.returncode == 0, result.stderr
    assert "VSCE_PAT is not set. Skipping Visual Studio Marketplace upload" in result.stdout
    assert not (tmp_path / "publish-args").exists()


def test_only_the_release_job_can_write_and_only_a_dispatch_starts_it() -> None:
    # Security review, finding 2: a moved tag must not run with a token that publishes.
    release = workflow("release.yml")
    assert set(trigger(release)) == {"workflow_dispatch"}
    assert release["permissions"] == {"contents": "read"}
    for name, job in release["jobs"].items():
        writes = {key for key, value in job.get("permissions", {}).items() if value == "write"}
        # And the two that only read a draft holding files staged from our own machines (only a
        # token that can write sees a draft): contents alone, no environment, no secret.
        reader = job.get("permissions") == {"contents": "write"} and "environment" not in job
        if name == "promote":
            assert job["uses"] == "./.github/workflows/release-promote.yml"
            assert writes == {"contents", "packages", "id-token", "attestations"}
            assert "steps" not in job
            continue
        assert (
            not writes
            or name == "release"
            or (name in ("mac-clients", "advisor-program") and reader)
        ), name
    assert release["jobs"]["release"]["permissions"]["contents"] == "write"
    # An input reaches shell code only as a validated boolean; any other goes through env.
    inputs = trigger(release)["workflow_dispatch"]["inputs"]
    for job in release["jobs"].values():
        for step in job.get("steps", []):
            for name in re.findall(r"\$\{\{\s*inputs\.(\w+)\s*\}\}", step.get("run", "")):
                assert inputs[name]["type"] == "boolean", (step.get("name"), name)


def test_the_shared_build_holds_every_build_and_publishes_nothing() -> None:
    build = workflow("release-build.yml")
    assert set(trigger(build)) == {"workflow_call"}
    assert set(build["jobs"]) == BUILD_JOBS
    for block in granted(build):
        assert set(block.values()) <= {"read"}, block
    text = (WORKFLOWS / "release-build.yml").read_text(encoding="utf-8")
    for word in PUBLISHING:
        assert word not in text, word
    assert "attest-build-provenance" not in text
    # The release's defaults are the shared workflow's, so a dry run that passes none builds them.
    release_inputs = trigger(workflow("release.yml"))["workflow_dispatch"]["inputs"]
    build_inputs = trigger(build)["workflow_call"]["inputs"]
    for name, spec in build_inputs.items():
        if name in release_inputs:
            assert spec.get("default") == release_inputs[name].get("default"), name
    assert build_inputs["sign"]["default"] is False


def test_native_keep_awake_runs_on_hosted_mac_and_windows() -> None:
    build = workflow("release-build.yml")["jobs"]
    assert build["desktop-remote-awake"] == {"uses": "./.github/workflows/desktop-remote-awake.yml"}
    assert "desktop-remote-awake" in build["required-jobs"]["needs"]
    native = workflow("desktop-remote-awake.yml")["jobs"]["native"]
    assert native["runs-on"] == "${{ matrix.runner }}"
    assert native["strategy"]["matrix"]["runner"] == ["macos-15", "windows-2025"]
    step = next(
        step for step in native["steps"] if step.get("name") == "Run remote-awake-native.cjs"
    )
    assert "node node_modules/electron/cli.js e2e/remote-awake-native.cjs" in step["run"]
    assert {"if", "continue-on-error"}.isdisjoint(step)
    assert "continue-on-error" not in native


def test_account_browser_check_uses_only_the_current_release_build_artifact() -> None:
    jobs = workflow("release-build.yml")["jobs"]
    producer = jobs["ragon"]
    caller = jobs["web-account-e2e"]
    assert caller["needs"] == ["ragon"]
    assert caller["uses"] == "./.github/workflows/web-account-e2e.yml"
    assert caller["with"] == {
        "runner": producer["runs-on"],
        "artifact_id": "${{ needs.ragon.outputs.artifact_id }}",
    }
    upload = next(step for step in producer["steps"] if step.get("id") == "binaries")
    assert upload["uses"].startswith("actions/upload-artifact@")
    assert upload["with"]["name"] == "ragon-binaries"
    assert producer["outputs"]["artifact_id"] == "${{ steps.binaries.outputs.artifact-id }}"

    browser = workflow("web-account-e2e.yml")
    assert set(trigger(browser)) == {"workflow_call"}
    assert set(trigger(browser)["workflow_call"]["inputs"]) == {"runner", "artifact_id"}
    assert browser["permissions"] == {"contents": "read"}
    job = browser["jobs"]["account-page"]
    assert job["runs-on"] == "${{ inputs.runner }}"
    checkout, require_id, download, *_ = job["steps"]
    assert checkout["uses"].startswith("actions/checkout@")
    assert checkout["with"]["persist-credentials"] is False
    assert require_id["env"] == {"ARTIFACT_ID": "${{ inputs.artifact_id }}"}
    assert "^[1-9][0-9]*$" in require_id["run"]
    assert download["uses"].startswith("actions/download-artifact@")
    assert download["with"] == {
        "artifact-ids": "${{ inputs.artifact_id }}",
        "merge-multiple": True,
        "path": "${{ runner.temp }}/release-binaries",
    }
    test = job["steps"][-1]
    assert test["env"]["RAGON_E2E_REQUIRE"] == "1"
    assert "tests/test_accounts_page_browser.py" in test["run"]
    # The create-account form of the sign-in page is pressed by this one (tracker 3051).
    assert "tests/test_accounts_signin_browser.py" in test["run"]
    assert "tests/test_web_ask_browser_gated.py" in test["run"]
    assert test["env"]["RAGON_BROWSER_E2E_MODULES"] == "${{ runner.temp }}/pw"


def test_the_dry_run_runs_by_hand_and_the_timer_and_calls_the_same_build_and_calls_the_same_build() -> (
    None
):
    dry = workflow("release-dry-run.yml")
    on = trigger(dry)
    # gx10's ragon-release-dry-run.timer is the only scheduler (a second one ran it twice a day).
    assert "schedule" not in on
    assert "workflow_dispatch" in on
    jobs = dry["jobs"]
    build = jobs["build"]
    assert build["uses"] == "./.github/workflows/release-build.yml"
    assert build["needs"] == "gate"
    # Every platform: the clients and the Mac dmgs, which a release dispatch leaves to an input.
    assert build["with"]["build_clients"] is True
    assert build["with"]["build_ide_extension"] is True
    # Never the release environment, so never the Apple identity either.
    assert build["with"]["sign"] is False
    assert not {"run_tests", "build_windows", "build_desktop", "build_ragon"} & set(build["with"])


def test_the_dry_run_cannot_tag_sign_or_publish() -> None:
    dry = workflow("release-dry-run.yml")
    text = (WORKFLOWS / "release-dry-run.yml").read_text(encoding="utf-8")
    for word in PUBLISHING:
        assert word not in text, word
    assert "environment:" not in text
    assert not any("environment" in job for job in dry["jobs"].values())
    assert "secrets." not in text
    assert dry["permissions"] == {"contents": "read"}
    # The report can update issues, and only the opt-in job can request provenance.
    expected = {"report": {"issues"}, "attest": {"id-token", "attestations"}}
    for name, job in dry["jobs"].items():
        writes = {key for key, value in job.get("permissions", {}).items() if value == "write"}
        assert writes == expected.get(name, set()), name


def test_dry_run_attestation_is_opt_in_and_carries_the_signed_bundle() -> None:
    dry = workflow("release-dry-run.yml")
    triggers = trigger(dry)
    assert triggers["workflow_dispatch"]["inputs"]["attest_build"] == {
        "description": "Generate signed build provenance for the dry-run artifacts",
        "type": "boolean",
        "default": False,
    }
    assert triggers["push"]["branches"] == ["release-dry-run/**"]
    job = dry["jobs"]["attest"]
    assert job["needs"] == ["gate", "build"]
    assert job["if"] == (
        "${{ inputs.attest_build && github.ref_name != 'next/0.9.12' "
        "&& github.ref_name != 'release/0.9.12' && needs.gate.outputs.run == 'true' "
        "&& needs.build.result == 'success' }}"
    )
    assert job["permissions"] == {
        "actions": "read",
        "contents": "read",
        "id-token": "write",
        "attestations": "write",
    }
    download, _, attest, upload = job["steps"]
    assert download["uses"].startswith("actions/download-artifact@")
    assert download["with"] == {
        "path": "build-output",
        "pattern": "!{release-note-row-*,suite-parts-*,windows-sidecars-part-*,desk-windows-runtime-part}",
    }
    assert attest["id"] == "provenance"
    assert attest["uses"] == (
        "actions/attest-build-provenance@4d101475d8b20a2381f78447822ac1eab6504dd8"
    )
    assert attest["with"] == {"subject-checksums": "dry-run-subjects.sha256"}
    assert upload["uses"].startswith("actions/upload-artifact@")
    assert upload["with"]["name"] == "dry-run-build-provenance"
    assert upload["with"]["path"].splitlines() == [
        "dry-run-subjects.sha256",
        "${{ steps.provenance.outputs.bundle-path }}",
    ]
    assert upload["with"]["if-no-files-found"] == "error"


@pytest.mark.skipif(
    sys.platform == "win32" or shutil.which("sha256sum") is None,
    reason="runs a step of an Ubuntu job with sha256sum",
)
def test_dry_run_hashes_nested_assets_without_colliding_names(tmp_path: Path) -> None:
    assets = tmp_path / "build-output"
    payloads = {
        "client-a/bin": b"client A",
        "client-b/bin": b"client B",
        "desktop/app 1": b"app",
        "python.whl": b"wheel",
    }
    for name, content in payloads.items():
        path = assets / name
        path.parent.mkdir(parents=True, exist_ok=True)
        path.write_bytes(content)
    step = workflow("release-dry-run.yml")["jobs"]["attest"]["steps"][1]
    subprocess.run(["bash", "-eo", "pipefail", "-c", step["run"]], cwd=tmp_path, check=True)
    manifest = (tmp_path / "dry-run-subjects.sha256").read_text()
    # sha256sum marks a file read as binary with `*`, which is how it reads every file on Windows.
    assert manifest.replace(" *./", "  ./").splitlines() == [
        f"{hashlib.sha256(content).hexdigest()}  ./{name}" for name, content in payloads.items()
    ]


@pytest.mark.skipif(
    sys.platform == "win32" or shutil.which("sha256sum") is None,
    reason="runs a step of an Ubuntu job with sha256sum",
)
def test_dry_run_rejects_an_empty_attestation_manifest(tmp_path: Path) -> None:
    (tmp_path / "build-output").mkdir()
    step = workflow("release-dry-run.yml")["jobs"]["attest"]["steps"][1]
    result = subprocess.run(
        ["bash", "-eo", "pipefail", "-c", step["run"]], cwd=tmp_path, check=False
    )
    assert result.returncode != 0


def test_dry_runs_always_build_and_run_suites() -> None:
    jobs = workflow("release-dry-run.yml")["jobs"]
    check = next(s for s in jobs["gate"]["steps"] if s.get("id") == "check")
    assert '"run=true"' in check["run"]
    assert '"run=false"' not in check["run"]
    assert "needs.gate.outputs.run" in jobs["build"]["if"]
    assert "needs.gate.outputs.run" in jobs["suites"]["if"]
    assert jobs["report"]["if"] == "${{ !cancelled() }}"
    assert jobs["report"]["steps"][0]["run"].rstrip().endswith("exit 1")


@pytest.mark.skipif(sys.platform == "win32", reason="runs the Ubuntu workflow's Bash gate")
def test_a_release_line_dispatch_opens_the_dry_run_gate(tmp_path: Path) -> None:
    dry_run = workflow("release-dry-run.yml")
    assert "workflow_dispatch" in trigger(dry_run)
    check = next(step for step in dry_run["jobs"]["gate"]["steps"] if step.get("id") == "check")
    output = tmp_path / "github-output"
    env = {
        "PATH": os.environ["PATH"],
        "GITHUB_EVENT_NAME": "workflow_dispatch",
        "GITHUB_REF": "refs/heads/next/0.9.13",
        "GITHUB_REF_NAME": "next/0.9.13",
        "GITHUB_RUN_NUMBER": "42",
        "GITHUB_OUTPUT": str(output),
    }
    result = subprocess.run(
        ["bash", "-e", "-c", check["run"]],
        cwd=ROOT,
        env=env,
        capture_output=True,
        text=True,
        check=False,
        timeout=15,
    )
    assert result.returncode == 0, result.stdout + result.stderr
    outputs = dict(line.split("=", 1) for line in output.read_text().splitlines())
    assert outputs["run"] == "true"


def test_release_line_dispatch_checks_have_no_branch_conditions() -> None:
    # Reporting and optional attestation can depend on the branch. A build or proof
    # must run the same checks for a dispatch on a release line as on main.
    root = "release-dry-run.yml"
    pending = [root]
    checked: set[str] = set()
    while pending:
        name = pending.pop()
        if name in checked:
            continue
        checked.add(name)
        for job_id, job in workflow(name)["jobs"].items():
            if name == root and job_id in {"report", "attest"}:
                continue
            uses = str(job.get("uses", ""))
            prefix = "./.github/workflows/"
            if uses.startswith(prefix):
                pending.append(uses.removeprefix(prefix))
            for node in [job, *job.get("steps", [])]:
                condition = str(node.get("if", ""))
                assert not re.search(r"\bgithub\.ref(?:_name)?\b", condition), (
                    f"{name}/{job_id}: a branch can skip a proof: {condition}"
                )


def test_the_report_opens_updates_and_closes_one_issue() -> None:
    report = workflow("release-dry-run.yml")["jobs"]["report"]
    assert report["needs"] == ["gate", "build", "suites", "e2e-remote", "codex-tests"]
    assert report["if"].startswith("${{ !cancelled()")
    assert report["env"]["TITLE"] == "Release dry run failing"
    run = str(report["steps"][0]["run"])
    assert 'select(.title == \\"$TITLE\\")' in run
    assert "--paginate" in run and "/jobs?per_page=100" in run
    assert 'gh issue create --title "$TITLE"' in run
    assert 'gh issue edit "$number"' in run
    assert 'gh issue close "$number"' in run
    assert '"$GITHUB_REF" == "refs/heads/main"' in run


# A stand-in for `gh` that pages issues as GitHub does: newest first, pull requests among them in the
# REST list, one page unless --paginate, and `issue list` cut at --limit before --jq sees it.
FAKE_GH: Final = r"""
import json, os, subprocess, sys
from urllib.parse import parse_qsl, urlsplit

args = sys.argv[1:]
with open(os.environ["FAKE_ISSUES"], encoding="utf-8") as handle:
    issues = json.load(handle)


def option(name, default=None):
    return args[args.index(name) + 1] if name in args else default


def jq(value):
    out = subprocess.run(
        ["jq", "-r", option("--jq")], input=json.dumps(value), capture_output=True, text=True, check=True
    )
    sys.stdout.write(out.stdout)


if args[:2] == ["issue", "list"]:
    assert "--search" not in args and option("--state") == "open", args
    plain = [i for i in issues if "pull_request" not in i]
    jq(plain[: int(option("--limit", "30"))])
elif args[0] == "api":
    path = next(a for a in args[1:] if a.startswith("repos/"))
    url = urlsplit(path)
    query = dict(parse_qsl(url.query))
    if url.path.endswith("/jobs"):
        jq({"jobs": []})
    elif url.path == "repos/o/r/issues":
        assert query.get("state", "open") == "open", args
        size, page = int(query.get("per_page", "30")), 1
        while True:
            if page == int(os.environ.get("FAKE_BROKEN_PAGE", "0")):
                sys.exit("HTTP 502")
            batch = issues[(page - 1) * size : page * size]
            jq(batch)
            if "--paginate" not in args or len(batch) < size:
                break
            page += 1
    else:
        sys.exit(f"not simulated: {args}")
elif args[0] == "issue" and args[1] in ("create", "edit", "comment", "close"):
    with open(os.environ["FAKE_LOG"], "a", encoding="utf-8") as log:
        log.write(" ".join(args[1:3] if args[1] != "create" else args[1:2]) + "\n")
else:
    sys.exit(f"not simulated: {args}")
"""


def _run_report(
    tmp_path: Path, issues: list[dict[str, Any]], passed: bool, broken_page: int = 0
) -> tuple[int, list[str]]:
    """Run the report step's script as Actions does (`bash -e`), against the stand-in `gh`."""
    bin_dir = tmp_path / "bin"
    bin_dir.mkdir()
    (bin_dir / "gh").write_text(f"#!{sys.executable}\n{FAKE_GH}", encoding="utf-8")
    (bin_dir / "gh").chmod(0o755)
    (tmp_path / "issues.json").write_text(json.dumps(issues), encoding="utf-8")
    step = workflow("release-dry-run.yml")["jobs"]["report"]["steps"][0]
    env = {
        "PATH": f"{bin_dir}{os.pathsep}{os.environ['PATH']}",
        "FAKE_ISSUES": str(tmp_path / "issues.json"),
        "FAKE_LOG": str(tmp_path / "log"),
        "FAKE_BROKEN_PAGE": str(broken_page),
        "GITHUB_SERVER_URL": "https://github.example",
        "GITHUB_REPOSITORY": "o/r",
        "GITHUB_RUN_ID": "1",
        "GITHUB_RUN_ATTEMPT": "1",
        "GITHUB_SHA": "a" * 40,
        "GITHUB_REF": "refs/heads/main",
        "GITHUB_REF_NAME": "main",
        "PASSED": "true" if passed else "false",
        "TITLE": "Release dry run failing",
    }
    result = subprocess.run(["bash", "-e", "-c", step["run"]], cwd=tmp_path, env=env, check=False)
    log = tmp_path / "log"
    return result.returncode, log.read_text().splitlines() if log.exists() else []


def _unrelated_issues(count: int) -> list[dict[str, Any]]:
    return [{"number": 1000 + n, "title": f"Other {n}"} for n in range(count, 0, -1)]


_POSIX_JQ: Final = pytest.mark.skipif(
    sys.platform == "win32" or shutil.which("jq") is None,
    reason="runs a step of an Ubuntu job with bash and jq",
)


@_POSIX_JQ
@pytest.mark.parametrize(
    ("passed", "status", "done"),
    [(True, 0, ["close 7"]), (False, 1, ["edit 7", "comment 7"])],
    ids=["success closes it", "failure updates it"],
)
def test_report_finds_old_open_incident(
    tmp_path: Path, passed: bool, status: int, done: list[str]
) -> None:
    issues = [*_unrelated_issues(200), {"number": 7, "title": "Release dry run failing"}]
    assert _run_report(tmp_path, issues, passed) == (status, done)


@_POSIX_JQ
def test_report_takes_only_the_exact_title_of_an_issue(tmp_path: Path) -> None:
    issues = [
        {"number": 9, "title": "Release dry run failing", "pull_request": {}},
        {"number": 8, "title": "Release dry run failing on Windows"},
        *_unrelated_issues(200),
    ]
    assert _run_report(tmp_path, issues, passed=False) == (1, ["create"])


@_POSIX_JQ
def test_report_writes_nothing_when_the_issues_cannot_be_read_in_full(tmp_path: Path) -> None:
    issues = [*_unrelated_issues(200), {"number": 7, "title": "Release dry run failing"}]
    status, done = _run_report(tmp_path, issues, passed=False, broken_page=2)
    assert status != 0 and done == []


def test_a_failing_codex_test_fails_the_dry_run() -> None:
    dry = workflow("release-dry-run.yml")
    job = dry["jobs"]["codex-tests"]
    assert job["needs"] == "gate" and job["runs-on"] == "ubuntu-24.04-arm"
    test = job["steps"][-1]
    # The whole suite: no filter narrows it, and nothing swallows its exit code.
    assert re.fullmatch(
        r"ragon-admin codex test --jobs 2 --test-threads 4 --memory-max \d+G", test["run"]
    )
    for part in (job, *job["steps"]):
        assert "continue-on-error" not in part
    assert "needs.codex-tests.result == 'success'" in dry["jobs"]["report"]["env"]["PASSED"]


def test_electron_is_fetched_once_before_any_desktop_test() -> None:
    # Electron's package fetches its binary on first `require`; vitest's workers raced to do it.
    for name, job in (
        ("release-build.yml", "desktop"),
        ("windows.yml", "desktop"),
        ("mac-preview.yml", "build"),
    ):
        steps = workflow(name)["jobs"][job]["steps"]
        electron = [s for s in steps if s.get("working-directory") == "desktop/electron"]
        lines = "\n".join(str(s["run"]) for s in electron).splitlines()
        script = "\n".join(line for line in lines if not line.lstrip().startswith("#"))
        fetch = script.index("node scripts/setup-electron.cjs")
        assert script.index("npm ci") < fetch < script.index("npm test"), name
        assert all(m.start() > fetch for m in re.finditer(r"npm test|vitest", script)), name


def test_the_release_build_tests_every_ragon_rs_package(tmp_path: Path) -> None:
    """Audit row 45: a crate added under ragon-rs/ must join the release's `cargo test`, or this fails.

    The export's codex-rs workspace holds the launcher and every crate reachable from it by path
    dependency, minus the ones the export excludes (those declare their own `[workspace]`). A `-p`
    naming anything else makes Cargo abort package selection; such a crate is tested by manifest.
    The leaf step lists the leaf crates as members, except those the builder's export lists already.
    """
    import tomllib

    from dreamference.runner.codex_branded_builder import RAGON_CRATE_DEST, CodexBrandedBuilder

    root = ROOT / "ragon-rs"
    manifests = {
        path.parent: tomllib.loads(path.read_text(encoding="utf-8"))
        for path in [root / "Cargo.toml", *root.glob("*/Cargo.toml")]
    }
    names = {d: m["package"]["name"] for d, m in manifests.items()}

    def path_deps(directory: Path) -> list[Path]:
        manifest = manifests[directory]
        tables = [manifest, *manifest.get("target", {}).values()]
        specs = [
            spec
            for table in tables
            for kind in ("dependencies", "dev-dependencies", "build-dependencies")
            for spec in table.get(kind, {}).values()
        ]
        paths = [
            (directory / spec["path"]).resolve()
            for spec in specs
            if isinstance(spec, dict) and "path" in spec
        ]
        return [path for path in paths if path in manifests]

    # A crate that a Codex patch depends on by path is a member too (0066: apply-patch asks same-file).
    patched = {
        (root / name).resolve()
        for patch in (ROOT / "codex-patches").glob("*.patch")
        for name in re.findall(
            r'^\+.*path = "\.\./ragon/([\w-]+)"', patch.read_text(encoding="utf-8"), re.M
        )
    }
    assert patched <= set(manifests)

    reachable, queue = set(), [root.resolve(), *patched]
    while queue:
        directory = queue.pop()
        if directory not in reachable:
            reachable.add(directory)
            queue.extend(path_deps(directory))
    standalone = {d for d, m in manifests.items() if "workspace" in m}
    members = {names[d] for d in reachable - standalone}
    leaves = {names[d] for d in set(manifests) - reachable - standalone}
    exported = {names[d] for d in standalone}
    # The export excludes exactly the standalone crates from its workspace.
    builder = (ROOT / "dreamference/runner/codex_branded_builder.py").read_text(encoding="utf-8")
    excluded = set(
        re.findall(r'"ragon/([\w-]+)"', builder.split("exclude = [", 1)[1].split("]", 1)[0])
    )
    assert excluded <= {d.name for d in standalone}

    steps = {
        step["name"]: step["run"]
        for job in ("ragon", "ragon-crates")
        for step in yaml.safe_load((WORKFLOWS / "release-build.yml").read_text(encoding="utf-8"))[
            "jobs"
        ][job]["steps"]
        if "name" in step and "run" in step
    }
    selected = set(re.findall(r"-p (\S+)", steps["Test every ragon-rs crate"]))
    assert selected == members, (
        selected ^ members,
        "-p must name exactly the exported workspace's members",
    )

    def looped(step: str) -> set[str]:
        loop = re.search(r"for crate in ([^;]+); do", steps[step])
        assert loop and "--manifest-path" in steps[step]
        return {"ragon-" + c for c in loop.group(1).split()}

    assert looped("Test the standalone ragon-rs crates in the export") == exported
    leaf_step = steps["Test the leaf ragon-rs crates"]
    assert set(re.findall(r"-p (\S+)", leaf_step)) == leaves
    listed = set(re.findall(r'"ragon/([\w-]+)"', leaf_step))
    # What the builder itself lists in an export that holds every crate.
    for directory in manifests:
        crate = tmp_path / RAGON_CRATE_DEST / directory.relative_to(root)
        crate.mkdir(parents=True, exist_ok=True)
        shutil.copy(directory / "Cargo.toml", crate)
    workspace = tmp_path / "codex-rs" / "Cargo.toml"
    workspace.write_text("[workspace]\nmembers = [\n]\n", encoding="utf-8")
    CodexBrandedBuilder._include_exported_leaf_members(str(tmp_path))
    built = {
        Path(member).name
        for member in tomllib.loads(workspace.read_text(encoding="utf-8"))["workspace"]["members"]
    }
    assert not listed & built, "a member listed twice"
    assert listed | built == {d.name for d in manifests if names[d] in leaves}


def test_programs_with_their_own_lockfile_run_their_whole_suite_and_stop_a_release() -> None:
    """`ragon-web-rs`, `ragon-docs-rs`, `ragon-code-rs`: every target of each, not only `--lib`."""
    job = yaml.safe_load((WORKFLOWS / "release-build.yml").read_text(encoding="utf-8"))["jobs"][
        "ragon"
    ]
    programs = {path.parent.name for path in ROOT.glob("*/Cargo.toml")} - {"ragon-rs"}
    whole = {
        step["working-directory"]
        for step in job["steps"]
        if step.get("working-directory") in programs
        and step["run"].splitlines()[-1] == "~/.cargo/bin/cargo test --release --locked"
        and "if" not in step
        and "continue-on-error" not in step
    }
    assert "continue-on-error" not in job
    assert whole == programs, f"no blocking step runs the whole suite of {programs - whole}"


def test_the_file_index_that_ships_cannot_be_told_its_free_memory() -> None:
    """Only `ragon-docs`'s own tests build its `test-host` feature (tracker #4099)."""
    crate = tomllib.loads((ROOT / "ragon-docs-rs/Cargo.toml").read_text(encoding="utf-8"))
    assert crate["features"] == {"test-host": []}, "nothing turns it on by default"
    assert crate["dev-dependencies"]["ragon-docs"] == {"path": ".", "features": ["test-host"]}
    assert "ragon-docs" not in crate["dependencies"]
    text = (WORKFLOWS / "release-build.yml").read_text(encoding="utf-8")
    assert 'grep -aq RAGON_DOCS_TEST_MEM "$bin/ragon-docs" || marker=$?' in text, "it is read"
    assert '[ "$marker" = 1 ] || {' in text, "only a program without the marker passes"
    builder = (ROOT / "dreamference/runner/codex_branded_builder.py").read_text(encoding="utf-8")
    assert "test-host" not in builder and "--all-features" not in builder


def test_the_e2e_step_leaves_no_spec_a_reason_to_skip_but_the_gate_fixtures() -> None:
    """The e2e step feeds the look and theme specs.

    The guard fails on any skip outside the fixture-bound specs.
    """
    run = next(
        step["run"]
        for step in yaml.safe_load((WORKFLOWS / "release-build.yml").read_text(encoding="utf-8"))[
            "jobs"
        ]["desktop"]["steps"]
        if step.get("name") == "Electron e2e specs"
    )
    assert 'export RAGON_LOOK_DIR="$RUNNER_TEMP/look"' in run
    assert run.index("RAGON_LOOK_DIR") < run.index("npm run e2e")
    assert run.index("RAGON_E2E_CHROME") < run.index("npm run e2e")
    assert r"--grep-invert 'gate-signin\.e2e\.ts'" in run
    exempt = re.search(r"grep -vE '([^']+)'", run)
    assert exempt is not None
    fixture_specs = {
        "node-pieces",
        "node-chat",
        "web-signin",
        "gate-forge",
        "admin-style-shots",
    }
    assert set(exempt.group(1).split("|")) == fixture_specs
    e2e = ROOT / "desktop" / "electron" / "e2e"
    admin = (e2e / "admin-entry.e2e.ts").read_text(encoding="utf-8")
    assert "test.skip(" not in admin
    packaged = next(
        step
        for step in workflow("release-build.yml")["jobs"]["desktop"]["steps"]
        if step.get("name") == "Packaged Admin against a disposable web primary"
    )
    assert "if" not in packaged
    assert packaged.get("continue-on-error") in (None, False)
    assert 'xvfb-run -a "$fixture_python" e2e/admin-primary.py "$app_dir/Ragon"' in packaged["run"]
    assert "playwright test -c e2e/playwright.config.ts admin-entry" in packaged["run"]
    assert "grep -Eq '^ +1 passed'" in packaged["run"]
    # The project goes in without its runtime dependencies: the embedding stack has no place in this job.
    assert [line for line in packaged["run"].splitlines() if "pip install" in line] == [
        '"$fixture_python" -m pip install --no-deps ../..',
        "\"$fixture_python\" -m pip install 'argon2-cffi>=23.1.0' 'cryptography>=42.0'",
    ]
    # Every spec that skips on an env var is fed here, required in its own step, or exempt above.
    skipping = {
        path.stem.removesuffix(".e2e")
        for path in e2e.glob("*.e2e.ts")
        if re.search(
            r"test\.skip\([^)]*(RAGON_GATE_E7_DIR|RAGON_E2E_NODE|\bout\b|dir\b)",
            path.read_text(encoding="utf-8"),
        )
    }
    assert skipping - (fixture_specs | {"gate-signin", "look", "theme"}) == set()


def test_desktop_release_runs_electron_tests_with_the_staged_launcher() -> None:
    steps = workflow("release-build.yml")["jobs"]["desktop"]["steps"]
    bundled = next(s for s in steps if s.get("name") == "Bundled binaries")
    for variable, binary in (
        ("RAGON_AUTOMATIONS_BIN", "ragon-automations"),
        ("RAGON_AUTOMATION_RUNNER_BIN", "ragon-automation-run-one"),
    ):
        companion = f"$RUNNER_TEMP/companions/{binary}"
        assert f'gunzip -c "dist/{binary}-$target.gz" > "{companion}"' in bundled["run"]
        assert f'echo "{variable}={companion}" >> "$GITHUB_ENV"' in bundled["run"]
    step = next(
        s
        for s in steps
        if s.get("working-directory") == "desktop/electron" and "npm test" in s["run"]
    )
    assert (
        step["env"]["RAGON_REAL_BIN"] == "${{ github.workspace }}/desktop/electron/resources/ragon"
    )
    lines = step["run"].splitlines()
    assert lines.index('test -x "$RAGON_REAL_BIN"') < lines.index("npm test")
    assert any(
        "RAGON_REQUIRE_REAL=1" in line and "src/automations.real.test.ts" in line for line in lines
    )
    # Tracker #1042: the handoff runs on the built app-server, and a skip there is a failure.
    handoff = next(line for line in lines if "src/handoff.appserver.test.ts" in line)
    assert "RAGON_REQUIRE_REAL=1" in handoff
    assert 'RAGON_APP_SERVER="$RAGON_REAL_BIN"' in handoff
    assert "||" not in handoff


def test_desktop_release_runs_the_ssh_project_on_the_bundled_ragon() -> None:
    """Tracker #996: the SSH acceptance test runs on the built `ragon`, and a skip there fails."""
    steps = workflow("release-build.yml")["jobs"]["desktop"]["steps"]
    names = [step.get("name") for step in steps]
    at = names.index("SSH project against the bundled ragon")
    # The e2e step installs bubblewrap and the AppArmor profile the proof runs under.
    assert names.index("Electron e2e specs") < at
    assert "if" not in steps[at] and "continue-on-error" not in steps[at]
    lines = steps[at]["run"].splitlines()
    assert "scripts/ci/ssh_project_proof.sh desktop/electron/resources/ragon" in lines
    proof = (ROOT / "scripts" / "ci" / "ssh_project_proof.sh").read_text(encoding="utf-8")
    assert "--setenv RAGON_REQUIRE_REAL 1" in proof
    assert "vitest run src/ssh-project.real.test.ts" in proof


def test_desktop_release_runs_real_ragon_docs_against_staged_binaries() -> None:
    """Tracker #23 / b-file-01: real-ragon.test.ts and docs.test.ts run with RAGON_REAL_DOCS=1."""
    steps = {s.get("name"): s for s in workflow("release-build.yml")["jobs"]["desktop"]["steps"]}
    bundled = steps["Bundled binaries"]["run"]
    assert 'gunzip -c "dist/ragon-docs-$target.gz" > "$RUNNER_TEMP/ragon-docs"' in bundled
    calls = steps["Desktop calls against the bundled ragon"]
    assert calls.get("continue-on-error") in (None, False)
    assert "if" not in calls
    run = calls["run"]
    assert 'test -x "$RUNNER_TEMP/ragon-docs"' in run
    assert 'RAGON_REAL_BIN="$PWD/resources/ragon"' in run
    assert 'RAGON_DOCS_BIN="$RUNNER_TEMP/ragon-docs"' in run
    assert "RAGON_REAL_DOCS=1" in run
    assert "src/real-ragon.test.ts" in run
    assert "src/docs.test.ts" in run
    assert 'export RAGON_DOCS_BIN="$RUNNER_TEMP/ragon-docs"' in steps["Electron e2e specs"]["run"]


def test_every_e2e_suite_runs_in_ci_and_a_skip_fails_the_run() -> None:
    """Audit row 46: the Electron specs and the Admin/Ask suites run in CI, headed, and fail on a skip."""
    steps = {s.get("name"): s for s in workflow("release-build.yml")["jobs"]["desktop"]["steps"]}
    desktop = workflow("release-build.yml")["jobs"]["desktop"]
    # A disabled step or job runs nothing and reports green: none of the e2e steps may carry an `if`.
    assert "if" not in desktop or "false" not in str(desktop["if"]).lower()
    for name in (
        "Electron e2e specs",
        "Packaged desktop sign-in",
        "Packaged first sign-in",
        "Admin and Ask browser suites",
    ):
        assert "if" not in steps[name], name
        assert steps[name].get("continue-on-error") in (None, False), name
    electron = steps["Electron e2e specs"]["run"]
    assert "xvfb-run -a npm run e2e" in electron
    assert "|| true" not in electron
    guard = next(line for line in electron.splitlines() if "grep -E '^ +- +[0-9]+ '" in line)
    assert guard.rstrip().endswith("exit 1; fi")
    assert (
        'python scripts/desktop_signin_release_check.py --app "$app" --version "$RAGON_VERSION"'
        in steps["Packaged desktop sign-in"]["run"].splitlines()
    )
    artifact = next(
        step
        for step in desktop["steps"]
        if step.get("with", {}).get("name", "").startswith("desktop-bundles-")
    )
    for name in ("Packaged desktop sign-in", "Packaged first sign-in"):
        assert desktop["steps"].index(steps[name]) < desktop["steps"].index(artifact), name
    admin = steps["Admin and Ask browser suites"]["run"]
    on_disk = {
        p.relative_to(ROOT / "desktop" / "ui").as_posix()
        for p in (ROOT / "desktop" / "ui" / "src" / "admin").rglob("*.e2e.mjs")
    }
    assert on_disk
    for spec in on_disk:
        assert spec in admin, spec
    assert "node --test" in admin and "CHROMIUM_EXECUTABLE" in admin
    qa = (WORKFLOWS / "windows-qa.yml").read_text(encoding="utf-8")
    assert "npm run e2e" in qa
    assert "if ($env:E2E_SKIP_OK -ne 'true') { throw $note }" in qa


def test_the_desktop_job_runs_every_admin_e2e_mjs_suite() -> None:
    """Admin .e2e.mjs suites match neither Vitest nor Playwright; only a `node --test` line runs them."""
    steps = yaml.safe_load((WORKFLOWS / "release-build.yml").read_text(encoding="utf-8"))["jobs"][
        "desktop"
    ]["steps"]
    ui = ROOT / "desktop" / "ui"
    on_disk = {p.relative_to(ui).as_posix() for p in (ui / "src" / "admin").rglob("*.e2e.mjs")}
    assert on_disk
    commands = [
        line.strip()
        for s in steps
        if s.get("working-directory") == "desktop/ui"
        for line in s.get("run", "").splitlines()
        if line.strip().startswith("node --test ")  # a commented-out line starts with '#'
    ]
    assert len(commands) == 1
    command = re.sub(r"\s+#.*$", "", commands[0])
    # The step runs in desktop/ui, so the arguments must be paths relative to it, as Node receives them.
    args = command.split()[2:]
    assert set(args) == on_disk and len(args) == len(on_disk)
    assert all((ui / a).is_file() for a in args)


# The `--jq` filters of the step, evaluated for a box without `jq`; any other filter fails.
_JQ_STANDIN: Final = """import json, sys

expression, path = sys.argv[1:]
with open(path, encoding="utf-8") as handle:
    doc = json.load(handle)
filters = {
    '(.head_repository.full_name == .repository.full_name)'
    ' and (.event | startswith("pull_request") | not)'
    ' and (.path == ".github/workflows/release.yml")': lambda d: (
        d["head_repository"]["full_name"] == d["repository"]["full_name"]
        and not d["event"].startswith("pull_request")
        and d["path"] == ".github/workflows/release.yml"
    ),
    "(.isDraft | not) and (.isPrerelease | not)": lambda d: (
        not d["isDraft"] and not d["isPrerelease"]
    ),
}
sys.stdout.buffer.write(b"true\\n" if filters[expression](doc) else b"false\\n")
"""


def _run_post_draft_step(
    tmp_path: Path,
    version: str,
    run_id: str,
    run_doc: dict[str, Any],
    release_doc: dict[str, Any],
    tamper_vsix: bool = False,
) -> subprocess.CompletedProcess[str]:
    step = next(
        s
        for s in workflow("ide-extension.yml")["jobs"]["open-vsx"]["steps"]
        if s.get("name") == "Artifact from a published draft release run"
    )
    work = tmp_path / "work"
    (work / "ragon-rs").mkdir(parents=True)
    key = tmp_path / "signer"
    subprocess.run(
        ["ssh-keygen", "-q", "-t", "ed25519", "-N", "", "-C", "test-signer", "-f", str(key)],
        check=True,
    )
    pub = Path(f"{key}.pub").read_text(encoding="utf-8").strip()
    (work / "ragon-rs" / "release-signing.pub").write_text(f"{pub}\n")

    fixtures = tmp_path / "fixtures"
    fixtures.mkdir(exist_ok=True)
    (fixtures / "run.json").write_text(json.dumps(run_doc))
    (fixtures / "release.json").write_text(json.dumps(release_doc))
    vsix_name = f"ragon-vscode-{version}.vsix"
    vsix_bytes = b"PK\x03\x04genuine-vsix"
    digest = hashlib.sha256(vsix_bytes).hexdigest()
    sums = f"{digest}  {vsix_name}\n"
    sums_path = fixtures / "SHA256SUMS"
    sums_path.write_text(sums, encoding="utf-8", newline="\n")
    subprocess.run(
        ["ssh-keygen", "-q", "-Y", "sign", "-f", str(key), "-n", "ragon-release", str(sums_path)],
        check=True,
    )
    artifact_vsix = b"PK\x03\x04tampered" if tamper_vsix else vsix_bytes
    (fixtures / vsix_name).write_bytes(artifact_vsix)

    bin_dir = tmp_path / "bin"
    bin_dir.mkdir(exist_ok=True)
    # The stand-in `gh` filters with `jq` where there is one, else with the same two filters here.
    filter_command = "jq -r"
    if shutil.which("jq") is None:
        script = fixtures / "filter.py"
        script.write_text(_JQ_STANDIN, encoding="utf-8")
        filter_command = f'"{Path(sys.executable).as_posix()}" "{script.as_posix()}"'
    gh = bin_dir / "gh"
    gh.write_text(
        "#!/usr/bin/env bash\nset -euo pipefail\n"
        f'fixtures="{fixtures.as_posix()}"\n'
        'if [[ "$1" == api ]]; then '
        f'{filter_command} "${{!#}}" "$fixtures/run.json"; exit 0; fi\n'
        'if [[ "$1" == release && "$2" == view ]]; then '
        f'{filter_command} "${{!#}}" "$fixtures/release.json"; exit 0; fi\n'
        'if [[ "$1" == run && "$2" == download ]]; then\n'
        "  mkdir -p ragon-vscode\n"
        f'  cp "$fixtures/{vsix_name}" "ragon-vscode/{vsix_name}"\n'
        "  exit 0\n"
        "fi\n"
        'if [[ "$1" == release && "$2" == download ]]; then\n'
        '  cp "$fixtures/SHA256SUMS" "$fixtures/SHA256SUMS.sig" release-sums/\n'
        "  exit 0\n"
        "fi\n"
        "exit 2\n",
        encoding="utf-8",
        newline="\n",
    )
    gh.chmod(gh.stat().st_mode | stat.S_IEXEC)
    env = {
        **os.environ,
        "PATH": f"{bin_dir}{os.pathsep}{os.environ['PATH']}",
        "GITHUB_REPOSITORY": "dreamference/ragon",
        "VERSION": version,
        "ARTIFACT_RUN_ID": run_id,
    }
    return subprocess.run(
        [shutil.which("bash"), "-euo", "pipefail", "-c", str(step["run"])],
        cwd=work,
        env=env,
        capture_output=True,
        text=True,
        timeout=30,
    )


@pytest.mark.skipif(
    sys.platform == "win32" or shutil.which("sha256sum") is None,
    reason="runs a step of an Ubuntu job with sha256sum",
)
@pytest.mark.parametrize("hide_jq", [False, True])
def test_post_draft_open_vsx_dispatch_verifies_run_release_state_and_signed_sums(
    tmp_path: Path, monkeypatch: pytest.MonkeyPatch, hide_jq: bool
) -> None:
    if hide_jq:
        which = shutil.which
        monkeypatch.setattr(shutil, "which", lambda name: None if name == "jq" else which(name))
    trusted_run = {
        "head_repository": {"full_name": "dreamference/ragon"},
        "repository": {"full_name": "dreamference/ragon"},
        "event": "workflow_dispatch",
        "path": ".github/workflows/release.yml",
    }
    published = {"isDraft": False, "isPrerelease": False}
    ok = _run_post_draft_step(tmp_path / "ok", "0.9.11.1", "42", trusted_run, published)
    assert ok.returncode == 0, ok.stderr + ok.stdout

    # Rejects pre-release version, pull_request run, unpublished draft, and tampered artifact.
    rc = _run_post_draft_step(tmp_path / "rc", "0.9.11-rc.1", "42", trusted_run, published)
    assert rc.returncode != 0
    pr_run = {**trusted_run, "event": "pull_request"}
    pr = _run_post_draft_step(tmp_path / "pr", "0.9.11", "42", pr_run, published)
    assert pr.returncode != 0
    draft = _run_post_draft_step(
        tmp_path / "draft", "0.9.11", "42", trusted_run, {"isDraft": True, "isPrerelease": False}
    )
    assert draft.returncode != 0
    bad = _run_post_draft_step(
        tmp_path / "bad", "0.9.11", "42", trusted_run, published, tamper_vsix=True
    )
    assert bad.returncode != 0


# Import names of setup.py's runtime dependencies, keyed by distribution name.
RUNTIME_IMPORTS: Final = {
    "pyyaml": "yaml",
    "toml": "toml",
    "rich": "rich",
    "requests": "requests",
    "sentence-transformers": "sentence_transformers",
    "sqlite-vec": "sqlite_vec",
    "tensorizer": "tensorizer",
    "einops": "einops",
    "Pillow": "PIL",
    "beautifulsoup4": "bs4",
    "safetensors": "safetensors",
    "argon2-cffi": "argon2",
    "cryptography": "cryptography",
}
ADMIN_FIXTURE_PROBE: Final = """
import importlib.abc, io, json, runpy, sys
from pathlib import Path

blocked = set(sys.argv[2].split(","))

class Missing(importlib.abc.MetaPathFinder):
    def find_spec(self, name, path=None, target=None):
        if name.partition(".")[0] in blocked:
            raise ModuleNotFoundError("not installed in the Admin fixture: " + name, name=name)

sys.meta_path.insert(0, Missing())
fixture = runpy.run_path(sys.argv[1])
fixture["seed"](Path.home())
from dreamference.accounts.accounts_service import AccountsService
from dreamference.admin import catalogue
from dreamference.admin.runner import AdminRunner
from dreamference.vllm_server.model_gate import ModelGate
from dreamference.vllm_server.model_gate_service import ModelGateService
from dreamference.vllm_server.model_gate_tls import ModelGateTls

ModelGateTls.ensure(names=["localhost"])
ModelGate.node_info()
replies = io.StringIO()
reads = [a for a in catalogue.load_catalogue()["actions"] if AdminRunner._is_read_worker_request({"action": a})]
assert reads
AdminRunner.run_read_worker(io.StringIO("".join(json.dumps({"action": a}) + "\\n" for a in reads)), replies)
assert len(replies.getvalue().splitlines()) == len(reads) + 1, replies.getvalue()
assert "not installed in the Admin fixture" not in replies.getvalue(), replies.getvalue()
"""


def _audit_recorder(directory: Path, filename: str) -> Path:
    directory.mkdir()
    logger = directory / "logger"
    logger.write_text(f'#!/bin/sh\nprintf "%s\\n" "$*" >> "$HOME/{filename}"\n', encoding="utf-8")
    logger.chmod(0o700)
    return directory


def _accounts_fixture_env(tmp_path: Path) -> dict[str, str]:
    # AccountsStore invokes logger even with a temporary HOME.
    fixture_bin = _audit_recorder(tmp_path / "fixture-bin", "fixture-audit.log")
    return {
        "PATH": os.pathsep.join((str(fixture_bin), os.environ["PATH"])),
        "HOME": str(tmp_path),
        "PYTHONPATH": str(ROOT),
        "DREAMFERENCE_ACCOUNTS_ENABLED": "1",
    }


@pytest.mark.skipif(
    sys.platform != "linux", reason="the release runs the packaged Admin fixture on Linux"
)
def test_packaged_admin_fixture_runs_with_only_the_packages_its_step_installs(
    tmp_path: Path,
    monkeypatch: pytest.MonkeyPatch,
) -> None:
    host_bin = _audit_recorder(tmp_path / "host-bin", "host-audit.log")
    monkeypatch.setenv("PATH", str(host_bin), prepend=os.pathsep)
    run = next(
        step["run"]
        for step in workflow("release-build.yml")["jobs"]["desktop"]["steps"]
        if step.get("name") == "Packaged Admin against a disposable web primary"
    )
    installed = set(re.findall(r"'([A-Za-z0-9_-]+)>=", run))
    blocked = sorted(module for name, module in RUNTIME_IMPORTS.items() if name not in installed)
    fixture = ROOT / "desktop" / "electron" / "e2e" / "admin-primary.py"
    env = _accounts_fixture_env(tmp_path)
    result = subprocess.run(
        [sys.executable, "-c", ADMIN_FIXTURE_PROBE, str(fixture), ",".join(blocked)],
        cwd=tmp_path,
        env=env,
        capture_output=True,
        text=True,
        timeout=120,
    )
    assert result.returncode == 0, result.stderr[-4000:]
    assert not (tmp_path / "host-audit.log").exists()
    audit = (tmp_path / "fixture-audit.log").read_text(encoding="utf-8")
    assert "-t ragon-accounts-audit user=desktop-admin-fixture event=create" in audit


ACCOUNTS_GATE_PROBE: Final = """
import importlib.abc, runpy, sys

blocked = set(sys.argv[2].split(","))

class Missing(importlib.abc.MetaPathFinder):
    def find_spec(self, name, path=None, target=None):
        if name.partition(".")[0] in blocked:
            raise ModuleNotFoundError("not installed in the accounts step: " + name, name=name)

sys.meta_path.insert(0, Missing())
sys.argv = [sys.argv[1], sys.argv[3]]
runpy.run_path(sys.argv[0], run_name="__main__")
"""


@pytest.mark.skipif(
    sys.platform != "linux", reason="the release runs the first-account gate test on Linux"
)
def test_desktop_accounts_step_installs_only_what_the_real_accounts_gate_needs(
    tmp_path: Path,
    monkeypatch: pytest.MonkeyPatch,
) -> None:
    """Tracker #1222: the embedding stack has no place in the desktop release job."""
    host_bin = _audit_recorder(tmp_path / "host-bin", "host-audit.log")
    monkeypatch.setenv("PATH", str(host_bin), prepend=os.pathsep)
    run = next(
        step["run"]
        for step in workflow("release-build.yml")["jobs"]["desktop"]["steps"]
        if step.get("name") == "Python for the node with accounts"
    )
    assert run.splitlines() == [
        "python -m pip install --no-deps -e .",
        "python -m pip install 'argon2-cffi>=23.1.0' 'cryptography>=42.0'",
    ]
    installed = set(re.findall(r"'([A-Za-z0-9_-]+)>=", run))
    blocked = sorted(module for name, module in RUNTIME_IMPORTS.items() if name not in installed)
    gate = ROOT / "desktop" / "electron" / "e2e" / "real-accounts-gate.py"
    env = _accounts_fixture_env(tmp_path)
    # The model server is a port nothing listens on: creating an account asks no model.
    command = [sys.executable, "-c", ACCOUNTS_GATE_PROBE, str(gate), ",".join(blocked), "9"]
    errors = tmp_path / "gate.err"
    with errors.open("w") as stderr:
        process = subprocess.Popen(
            command, cwd=tmp_path, env=env, stdout=subprocess.PIPE, stderr=stderr, text=True
        )
        watchdog = threading.Timer(120, process.kill)
        watchdog.start()
        try:
            assert process.stdout is not None
            line = process.stdout.readline()
            assert line.startswith("GATE https://"), errors.read_text()[-4000:]
            body = json.dumps(
                {"username": "ann", "password": "scratch-first-account-1", "client_id": "codex-cli"}
            ).encode()
            request = urllib.request.Request(
                line.split()[1] + "/ragon/v1/users",
                data=body,
                headers={"Content-Type": "application/json"},
            )
            authority = tmp_path / ".local" / "share" / "dreamference" / "tls" / "ca.pem"
            trust = ssl.create_default_context(cafile=str(authority))
            with urllib.request.urlopen(request, timeout=30, context=trust) as answer:
                assert json.load(answer)["access_token"]
        finally:
            watchdog.cancel()
            process.kill()
            process.wait()
    assert not (tmp_path / "host-audit.log").exists()
    audit = (tmp_path / "fixture-audit.log").read_text(encoding="utf-8")
    assert "-t ragon-accounts-audit user=ann event=create" in audit
