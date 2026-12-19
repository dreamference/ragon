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
import stat
import subprocess
from pathlib import Path
from typing import Any, Final

import yaml

ROOT: Final = Path(__file__).resolve().parent.parent
WORKFLOWS: Final = ROOT / ".github" / "workflows"
BUILD_JOBS: Final = {
    "test",
    "release-note-row",
    "python-dist",
    "desktop",
    "desk-bundles",
    "ragon",
    "windows",
    "ragon-clients",
    "mac-engine",
    "desktop-mac",
    "ide-extension",
}
PUBLISHING: Final = (
    "gh release",
    "git tag",
    "git push",
    "RELEASE_SIGNING_KEY",
    "ssh-keygen",
    "attest-build-provenance",
    "ovsx",
    "OVSX_PAT",
)


def workflow(name: str) -> dict[Any, Any]:
    data = yaml.safe_load((WORKFLOWS / name).read_text())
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
    assert set(jobs) == {"validate", "mac-clients", "build", "release", "open-vsx"}
    assert jobs["build"]["uses"] == "./.github/workflows/release-build.yml"
    assert jobs["release"]["needs"] == ["validate", "build", "mac-clients"]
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
    }:
        assert passed[name] == f"${{{{ inputs.{name} }}}}", name


def test_the_extension_reaches_open_vsx_only_after_a_published_release() -> None:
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
    assert upload["secrets"] == {"OVSX_PAT": "${{ secrets.OVSX_PAT }}"}
    release_inputs = trigger(workflow("release.yml"))["workflow_dispatch"]["inputs"]
    build_inputs = trigger(workflow("release-build.yml"))["workflow_call"]["inputs"]
    assert release_inputs["build_ide_extension"]["default"] is False
    assert build_inputs["build_ide_extension"]["default"] is False
    build = workflow("release-build.yml")["jobs"]["ide-extension"]
    assert build["uses"] == "./.github/workflows/ide-extension.yml"
    assert "inputs.build_ide_extension" in build["if"]
    assert "publish" not in build["with"] and "secrets" not in build
    ide_workflow = workflow("ide-extension.yml")
    dispatch_inputs = trigger(ide_workflow)["workflow_dispatch"]["inputs"]
    assert set(dispatch_inputs) == {"version", "publish", "artifact_run_id"}
    extension = ide_workflow["jobs"]
    assert extension["vsix"]["if"] == "${{ !inputs.publish }}"
    assert "environment" not in extension["vsix"]
    assert extension["open-vsx"]["if"] == "${{ inputs.publish }}"
    assert extension["open-vsx"]["environment"] == "release"
    assert "uses: actions/download-artifact" in (WORKFLOWS / "ide-extension.yml").read_text()
    # One asset name in the script that packs it, the workflow that uploads it and the command that
    # downloads it (`ragon ide install`), and one extension id in the manifest and that command.
    root = WORKFLOWS.parent.parent
    assert (
        'out="ragon-vscode-$version.vsix"'
        in (root / "ide" / "vscode" / "scripts" / "package.sh").read_text()
    )
    assert "ragon-vscode-$VERSION.vsix" in (WORKFLOWS / "ide-extension.yml").read_text()
    installer = (root / "ragon-rs" / "src" / "ide_install.rs").read_text()
    assert 'format!("ragon-vscode-{}.vsix"' in installer
    manifest = json.loads((root / "ide" / "vscode" / "package.json").read_text())
    assert f'EXTENSION_ID: &str = "{manifest["publisher"]}.{manifest["name"]}";' in installer


def test_only_the_release_job_can_write_and_only_a_dispatch_starts_it() -> None:
    # Security review, finding 2: a moved tag must not run with a token that publishes.
    release = workflow("release.yml")
    assert set(trigger(release)) == {"workflow_dispatch"}
    assert release["permissions"] == {"contents": "read"}
    for name, job in release["jobs"].items():
        writes = {key for key, value in job.get("permissions", {}).items() if value == "write"}
        # And mac-clients, which only reads the draft holding the Mac files staged from our own Mac
        # (only a token that can write sees a draft): contents alone, no environment, no secret.
        reader = job.get("permissions") == {"contents": "write"} and "environment" not in job
        assert not writes or name == "release" or (name == "mac-clients" and reader), name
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
    text = (WORKFLOWS / "release-build.yml").read_text()
    for word in PUBLISHING:
        assert word not in text, word
    # The release's defaults are the shared workflow's, so a dry run that passes none builds them.
    release_inputs = trigger(workflow("release.yml"))["workflow_dispatch"]["inputs"]
    build_inputs = trigger(build)["workflow_call"]["inputs"]
    for name, spec in build_inputs.items():
        if name in release_inputs:
            assert spec.get("default") == release_inputs[name].get("default"), name
    assert build_inputs["sign"]["default"] is False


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
    text = (WORKFLOWS / "release-dry-run.yml").read_text()
    for word in PUBLISHING:
        assert word not in text, word
    assert "environment:" not in text
    assert not any("environment" in job for job in dry["jobs"].values())
    assert "secrets." not in text
    assert dry["permissions"] == {"contents": "read"}
    # Only the report may write, and only issues.
    for name, job in dry["jobs"].items():
        writes = {key for key, value in job.get("permissions", {}).items() if value == "write"}
        assert writes == ({"issues"} if name == "report" else set()), name


def test_a_scheduled_run_is_skipped_when_main_has_not_moved() -> None:
    gate = workflow("release-dry-run.yml")["jobs"]["gate"]
    check = next(s for s in gate["steps"] if s.get("id") == "check")
    run = str(check["run"])
    assert '"$EVENT" == "schedule"' in run
    assert "release-dry-run.yml/runs?branch=main&status=success&per_page=1" in run
    assert '"$last" == "$GITHUB_SHA"' in run
    assert "run=false" in run


def test_the_report_opens_updates_and_closes_one_issue() -> None:
    report = workflow("release-dry-run.yml")["jobs"]["report"]
    assert report["needs"] == ["gate", "build"]
    assert report["if"].startswith("${{ !cancelled()")
    assert report["env"]["TITLE"] == "Release dry run failing"
    run = str(report["steps"][0]["run"])
    assert 'select(.title == \\"$TITLE\\")' in run
    assert "--paginate" in run and "/jobs?per_page=100" in run
    assert 'gh issue create --title "$TITLE"' in run
    assert 'gh issue edit "$number"' in run
    assert 'gh issue close "$number"' in run
    assert '"$GITHUB_REF" == "refs/heads/main"' in run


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
        fetch = script.index("node node_modules/electron/install.js")
        assert script.index("npm ci") < fetch < script.index("npm test"), name
        assert all(m.start() > fetch for m in re.finditer(r"npm test|vitest", script)), name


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
    pub = Path(f"{key}.pub").read_text().strip()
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
    sums_path.write_text(sums)
    subprocess.run(
        ["ssh-keygen", "-q", "-Y", "sign", "-f", str(key), "-n", "ragon-release", str(sums_path)],
        check=True,
    )
    artifact_vsix = b"PK\x03\x04tampered" if tamper_vsix else vsix_bytes
    (fixtures / vsix_name).write_bytes(artifact_vsix)

    bin_dir = tmp_path / "bin"
    bin_dir.mkdir(exist_ok=True)
    gh = bin_dir / "gh"
    gh.write_text(
        "#!/usr/bin/env bash\nset -euo pipefail\n"
        f'fixtures="{fixtures}"\n'
        'if [[ "$1" == api ]]; then jq -r "${!#}" "$fixtures/run.json"; exit 0; fi\n'
        'if [[ "$1" == release && "$2" == view ]]; then jq -r "${!#}" "$fixtures/release.json"; exit 0; fi\n'
        'if [[ "$1" == run && "$2" == download ]]; then\n'
        "  mkdir -p ragon-vscode\n"
        f'  cp "$fixtures/{vsix_name}" "ragon-vscode/{vsix_name}"\n'
        "  exit 0\n"
        "fi\n"
        'if [[ "$1" == release && "$2" == download ]]; then\n'
        '  cp "$fixtures/SHA256SUMS" "$fixtures/SHA256SUMS.sig" release-sums/\n'
        "  exit 0\n"
        "fi\n"
        "exit 2\n"
    )
    gh.chmod(gh.stat().st_mode | stat.S_IEXEC)
    env = {
        **os.environ,
        "PATH": f"{bin_dir}:{os.environ['PATH']}",
        "GITHUB_REPOSITORY": "dreamference/ragon",
        "VERSION": version,
        "ARTIFACT_RUN_ID": run_id,
    }
    return subprocess.run(
        ["bash", "-euo", "pipefail", "-c", str(step["run"])],
        cwd=work,
        env=env,
        capture_output=True,
        text=True,
        timeout=30,
    )


def test_post_draft_open_vsx_dispatch_verifies_run_release_state_and_signed_sums(
    tmp_path: Path,
) -> None:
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
