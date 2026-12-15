"""The weekly pre-release of the next branch: `scripts/weekly_prerelease.py` and its path in release.yml.

A pre-release is never Latest and never offered to stable nodes; a suffixed version can only go out
as one; a Linux and Mac pre-release is checked against the previous release without its Windows
assets; and the Friday script dispatches only a head the short quality check passed.
"""

import importlib.util
import json
import os
import subprocess
import sys
from pathlib import Path

import pytest
import yaml

ROOT = Path(__file__).resolve().parent.parent
HEAD = "b199fc71f20785fbddf5c857e0c205538372c233"
OLD = "6a1cedfc22027e719d6570f4f9e17d24140d302a"


@pytest.fixture(scope="module")
def weekly():
    spec = importlib.util.spec_from_file_location(
        "weekly_prerelease", str(ROOT / "scripts" / "weekly_prerelease.py")
    )
    module = importlib.util.module_from_spec(spec)
    spec.loader.exec_module(module)
    return module


def _release_workflow():
    return yaml.safe_load(
        (ROOT / ".github" / "workflows" / "release.yml").read_text(encoding="utf-8")
    )


def _step(job, name):
    return next(step for step in job["steps"] if step.get("name") == name)


def _run_step(step, cwd, **env):
    step_env = {**os.environ, **env}
    step_env["PATH"] = os.pathsep.join((str(Path(sys.executable).parent), step_env["PATH"]))
    return subprocess.run(
        ["bash", "-e", "-o", "pipefail", "-c", step["run"]],
        cwd=cwd,
        env=step_env,
        capture_output=True,
        text=True,
        check=False,
    )


class FakeGitHub:
    """Answers git ls-remote with ``refs`` and GitHub's compare with ``status``; records every call."""

    def __init__(self, refs: dict[str, str], status: str = "behind"):
        self.refs = refs
        self.status = status
        self.calls: list[list[str]] = []

    def __call__(self, args):
        args = list(args)
        self.calls.append(args)
        if args[:2] == ["git", "ls-remote"]:
            return "".join(f"{sha}\t{ref}\n" for ref, sha in self.refs.items())
        if args[:2] == ["gh", "api"] and "/compare/" in args[2]:
            return self.status + "\n"
        return ""


def _verdict(tmp_path, passed=True):
    path = tmp_path / "verdict.json"
    path.write_text(json.dumps({"passed": passed, "p": 0.01}), encoding="utf-8")
    return path


# --- the Friday script ---------------------------------------------------------------------------


def test_the_number_follows_every_earlier_beta_tag_or_branch(weekly):
    assert weekly.next_number([], "0.9.11") == 1
    refs = [
        "refs/tags/v0.9.11-beta.1",
        "refs/tags/v0.9.11-beta.2",
        # A week whose run failed left its branch but no tag: its number is not reused.
        "refs/heads/release/0.9.11-beta.3",
        # Neither a candidate nor another version counts.
        "refs/tags/v0.9.11-rc.7",
        "refs/tags/v0.9.12-beta.9",
        "refs/tags/v0.9.10.1",
    ]
    assert weekly.next_number(refs, "0.9.11") == 4


def test_the_version_never_collides_with_a_patch_release_or_a_candidate():
    from packaging.version import Version

    beta = Version("0.9.11-beta.1")
    assert Version("0.9.10.1") < Version("0.9.10.9") < beta < Version("0.9.11-beta.2")
    assert Version("0.9.11-beta.2") < Version("0.9.11-rc.1") < Version("0.9.11")
    # The wheel version is its own: 'pre' would have read as the rc's.
    assert str(beta) == "0.9.11b1" and str(Version("0.9.11-pre.1")) == str(Version("0.9.11-rc.1"))


def test_a_commit_already_released_is_not_released_again(weekly, tmp_path, capsys):
    github = FakeGitHub({"refs/tags/v0.9.11-beta.1": HEAD})
    argv = ["--quality", str(_verdict(tmp_path)), "--quality-sha", HEAD, "--go"]
    assert weekly.main(argv, github) == 0
    assert "released as v0.9.11-beta.1" in capsys.readouterr().out
    assert [call[:2] for call in github.calls] == [["git", "ls-remote"]]


@pytest.mark.parametrize(
    ("passed", "sha", "why"),
    [
        (False, HEAD, "did not pass"),
        (True, HEAD[:12], "not a full commit id"),
        (True, "", "not a full commit id"),
    ],
)
def test_the_quality_check_must_pass_on_a_full_commit(weekly, tmp_path, capsys, passed, sha, why):
    github = FakeGitHub({"refs/tags/v0.9.11-beta.1": OLD})
    argv = ["--quality", str(_verdict(tmp_path, passed)), "--quality-sha", sha, "--go"]
    assert weekly.main(argv, github) == 1
    assert why in capsys.readouterr().out
    assert github.calls == []


@pytest.mark.parametrize(
    ("status", "ok"), [("identical", True), ("behind", True), ("ahead", False), ("diverged", False)]
)
def test_the_checked_commit_must_be_on_the_next_branch(weekly, tmp_path, capsys, status, ok):
    github = FakeGitHub({"refs/tags/v0.9.11-beta.1": OLD}, status)
    argv = ["--quality", str(_verdict(tmp_path)), "--quality-sha", HEAD]
    assert weekly.main(argv, github) == (0 if ok else 1)
    compare = github.calls[1]
    assert compare[:3] == ["gh", "api", f"repos/dreamference/ragon/compare/next/0.9.11...{HEAD}"]
    assert ("PLAN" in capsys.readouterr().out) is ok


def test_the_plan_changes_nothing_and_go_branches_the_checked_commit(weekly, tmp_path, capsys):
    # The night's commit, although the branch has moved on since (status "behind").
    refs = {"refs/tags/v0.9.11-beta.1": OLD}
    argv = ["--quality", str(_verdict(tmp_path)), "--quality-sha", HEAD.upper()]
    plan = FakeGitHub(refs)
    assert weekly.main(argv, plan) == 0
    assert "PLAN v0.9.11-beta.2" in capsys.readouterr().out
    assert len(plan.calls) == 2

    github = FakeGitHub(refs)
    assert weekly.main([*argv, "--go"], github) == 0
    create, dispatch = github.calls[2:]
    assert create[:4] == ["gh", "api", "--method", "POST"]
    assert "ref=refs/heads/release/0.9.11-beta.2" in create and f"sha={HEAD}" in create
    assert dispatch[:4] == ["gh", "workflow", "run", "release.yml"]
    assert dispatch[dispatch.index("--ref") + 1] == "release/0.9.11-beta.2"
    fields = dict(dispatch[i + 1].split("=", 1) for i, a in enumerate(dispatch) if a == "-f")
    assert fields["version"] == "0.9.11-beta.2"
    assert fields["prerelease"] == "true" and fields["draft"] == "false"
    assert fields["generated_notes"] == "true" and fields["run_tests"] == "true"
    assert fields["build_windows"] == "false"
    assert fields["build_clients"] == "true" and fields["build_mac_preview"] == "true"


def test_every_dispatched_input_is_one_release_yml_declares(weekly):
    declared = _release_workflow()[True]["workflow_dispatch"]["inputs"]
    assert set(weekly.DISPATCH_INPUTS) | {"version"} <= set(declared)


def test_the_windows_names_match_the_asset_checks(weekly):
    spec = importlib.util.spec_from_file_location(
        "release_asset_check", str(ROOT / "scripts" / "release_asset_check.py")
    )
    check = importlib.util.module_from_spec(spec)
    spec.loader.exec_module(check)
    assert weekly.WINDOWS_ASSET.pattern == check._WINDOWS_ASSET.pattern


def test_verify_wants_a_signed_linux_and_mac_pre_release_behind_a_full_latest(weekly):
    good = {
        "tagName": "v0.9.11-beta.1",
        "isPrerelease": True,
        "isDraft": False,
        "assets": [
            {"name": n}
            for n in (
                "SHA256SUMS",
                "SHA256SUMS.sig",
                "install.sh",
                "ragon-aarch64-unknown-linux-gnu.gz",
            )
        ],
    }
    assert weekly.verify_problems(good, "v0.9.10.1", "0.9.11-beta.1") == []
    assert weekly.verify_problems({**good, "isPrerelease": False}, "v0.9.10.1", "0.9.11-beta.1")
    assert weekly.verify_problems(good, "v0.9.11-beta.1", "0.9.11-beta.1")
    windows = {**good, "assets": [*good["assets"], {"name": "Ragon-Setup-0.9.11-beta.1-x64.exe"}]}
    assert any(
        "Windows" in p for p in weekly.verify_problems(windows, "v0.9.10.1", "0.9.11-beta.1")
    )


# --- release.yml's pre-release path ---------------------------------------------------------------


@pytest.mark.parametrize(
    ("version", "prerelease", "ok"),
    [
        ("0.9.11-beta.1", "true", True),
        ("0.9.11-beta.1", "false", False),
        ("0.9.10-rc.1", "false", False),
        ("0.9.10.1", "false", True),
        ("0.9.10.1", "true", False),
    ],
)
def test_a_suffixed_version_goes_out_only_as_a_pre_release(tmp_path, version, prerelease, ok):
    subprocess.run(["git", "init", "-q", str(tmp_path)], check=True)
    step = _step(
        _release_workflow()["jobs"]["validate"], "Check version format and that the tag is free"
    )
    assert step["env"]["PRERELEASE"] == "${{ inputs.prerelease }}"
    result = _run_step(step, tmp_path, VERSION=version, TAG=f"v{version}", PRERELEASE=prerelease)
    assert (result.returncode == 0) is ok, result.stdout + result.stderr


def test_a_pre_release_is_never_latest():
    run = _step(_release_workflow()["jobs"]["release"], "Publish GitHub release")["run"]
    assert "flags+=(--prerelease --latest=false)" in run


def _asset_check(tmp_path, previous, present):
    (tmp_path / "source" / "scripts").mkdir(parents=True, exist_ok=True)
    (tmp_path / "source" / "scripts" / "release_asset_check.py").write_text(
        (ROOT / "scripts" / "release_asset_check.py").read_text(encoding="utf-8"), encoding="utf-8"
    )
    artifacts = tmp_path / "artifacts"
    artifacts.mkdir(exist_ok=True)
    for name in present:
        (artifacts / name).touch()
    gh = tmp_path / "gh"
    gh.write_text(
        '#!/bin/sh\nif [ "$2" = list ]; then echo v0.9.10.1; else printf "%s\\n" '
        + " ".join(previous)
        + "; fi\n",
        encoding="utf-8",
    )
    gh.chmod(0o755)
    step = _step(
        _release_workflow()["jobs"]["release"], "Check the assets against the previous release"
    )
    assert step["env"]["PRERELEASE"] == "${{ inputs.prerelease }}"
    assert step["env"]["BUILD_WINDOWS"] == "${{ inputs.build_windows }}"
    step["run"] = step["run"].replace("${{ inputs.allow_fewer_assets }}", "false")
    return step, {
        "PATH": f"{tmp_path}{os.pathsep}{os.environ['PATH']}",
        "GITHUB_REPOSITORY": "test/repo",
        "VERSION": "0.9.11-beta.1",
        "SKIP_RELEASE_NOTES": "true",
    }


def test_a_linux_and_mac_pre_release_is_checked_without_the_windows_assets(tmp_path):
    previous = [
        "dreamference-0.9.10.1-py3-none-any.whl",
        "ragon_0.9.10.1_arm64.deb",
        "ragon-x86_64-apple-darwin.gz",
        "ragon-x86_64-pc-windows-msvc.gz",
        "Ragon-Setup-0.9.10.1-x64.exe",
        "ragon-engine-0.9.10.1-windows-gfx1151.zip",
        "install.ps1",
    ]
    present = [
        "dreamference-0.9.11b1-py3-none-any.whl",
        "ragon_0.9.11~beta.1_arm64.deb",
        "ragon-x86_64-apple-darwin.gz",
        "ragon-engine-macos-arm64-0.9.11-beta.1.tar.gz",
        "install.ps1",
    ]
    step, env = _asset_check(tmp_path, previous, present)
    pre = _run_step(step, tmp_path, PRERELEASE="true", BUILD_WINDOWS="false", **env)
    assert pre.returncode == 0, pre.stdout + pre.stderr
    assert "3 Windows assets" in pre.stdout
    # A full release (or one that built Windows) still needs every Windows asset and the engine.
    full = _run_step(step, tmp_path, PRERELEASE="false", BUILD_WINDOWS="false", **env)
    assert full.returncode == 1 and "windows-gfx1151.zip" in full.stdout
    # Without Windows, a missing Linux or Mac asset still stops the pre-release.
    (tmp_path / "artifacts" / "ragon-x86_64-apple-darwin.gz").unlink()
    missing = _run_step(step, tmp_path, PRERELEASE="true", BUILD_WINDOWS="false", **env)
    assert missing.returncode == 1 and "ragon-x86_64-apple-darwin.gz" in missing.stdout


def test_ragon_update_refuses_a_latest_answer_that_is_a_pre_release():
    """The Rust unit test is `a_pre_release_or_a_draft_is_never_offered_as_an_update`; this pins the call."""
    source = (ROOT / "ragon-rs" / "src" / "update.rs").read_text(encoding="utf-8")
    fetch = source.index('format!("{GITHUB_API}repos/{repo}/releases/latest")')
    guard = source.index("if !offered_as_update(&release)", fetch)
    use = source.index("let latest = tag.trim_start_matches('v');", fetch)
    assert fetch < guard < use
