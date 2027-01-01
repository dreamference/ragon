"""The weekly pre-release of the next branch: `scripts/weekly_prerelease.py` and its path in release.yml.

A pre-release is never Latest and never offered to stable nodes; a suffixed version can only go out
as one; a Linux and Mac pre-release carries no Windows file (its PowerShell scripts are left out
before SHA256SUMS is written and signed, and any other Windows file stops it); and the Friday script
dispatches only the commit whose quality verdict records that very commit.
"""

import importlib.util
import json
import os
import re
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
    if sys.platform == "win32":
        pytest.skip("release.yml validate/release run: steps target ubuntu-latest bash")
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


def _verdict(tmp_path, passed=True, commit=HEAD):
    """The verdict JSON as the coordinator makes it: swe_bench_verdict.py --json on two graded runs.

    ``commit`` is passed as --candidate-commit (None: not passed). A pass resolves the whole slice in
    both runs; a fail resolves nothing in the candidate.
    """
    ids = [f"repo__issue-{n}" for n in range(3)]
    (tmp_path / "slice.txt").write_text("\n".join(ids) + "\n", encoding="utf-8")
    for run, resolved in (("baseline", True), ("candidate", passed)):
        report = {"benchmark_form": "standard", "results": {i: {"resolved": resolved} for i in ids}}
        (tmp_path / f"{run}.json").write_text(json.dumps(report), encoding="utf-8")
    command = [
        sys.executable,
        str(ROOT / "scripts" / "swe_bench_verdict.py"),
        "--slice", str(tmp_path / "slice.txt"),
        "--baseline", str(tmp_path / "baseline.json"),
        "--candidate", str(tmp_path / "candidate.json"),
        "--json",
    ]  # fmt: skip
    if commit is not None:
        command += ["--candidate-commit", commit]
    result = subprocess.run(command, capture_output=True, text=True, check=False)
    assert result.returncode == (0 if passed else 1), result.stderr
    path = tmp_path / "verdict.json"
    path.write_text(result.stdout, encoding="utf-8")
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
    "case",
    [
        (False, HEAD, HEAD, "did not pass"),
        (True, HEAD, HEAD[:12], "not a full commit id"),
        # A verdict that records no commit cannot clear any candidate.
        (True, None, HEAD, "records no full candidate_commit"),
        # A stale (Thursday) verdict for another commit cannot clear Friday's candidate.
        (True, OLD, HEAD, f"is for {OLD}, not for the candidate {HEAD}"),
    ],
)
def test_the_quality_verdict_must_record_the_candidate_and_pass(weekly, tmp_path, capsys, case):
    passed, tested, sha, why = case
    github = FakeGitHub({"refs/tags/v0.9.11-beta.1": OLD})
    argv = ["--quality", str(_verdict(tmp_path, passed, tested)), "--quality-sha", sha, "--go"]
    assert weekly.main(argv, github) == 1
    assert why in capsys.readouterr().out
    # Refused before any call to GitHub, so no branch is created and nothing dispatched.
    assert github.calls == []


def test_the_verdict_records_only_a_full_commit(tmp_path):
    with pytest.raises(AssertionError):
        _verdict(tmp_path, True, HEAD[:12])
    assert (
        json.loads(_verdict(tmp_path, True, HEAD.upper()).read_text(encoding="utf-8"))[
            "candidate_commit"
        ]
        == HEAD
    )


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


def test_the_windows_names_match_the_asset_checks(weekly, monkeypatch):
    monkeypatch.syspath_prepend(str(ROOT / "scripts"))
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
                "ragon-aarch64-apple-darwin.gz",
            )
        ],
    }
    assert weekly.verify_problems(good, "v0.9.10.1", "0.9.11-beta.1") == []
    assert weekly.verify_problems({**good, "isPrerelease": False}, "v0.9.10.1", "0.9.11-beta.1")
    assert weekly.verify_problems(good, "v0.9.11-beta.1", "0.9.11-beta.1")
    for name in ("Ragon-Setup-0.9.11-beta.1-x64.exe", "install.ps1", "fit.ps1"):
        windows = {**good, "assets": [*good["assets"], {"name": name}]}
        problems = weekly.verify_problems(windows, "v0.9.10.1", "0.9.11-beta.1")
        assert any("Windows" in p and name in p for p in problems), name
    # A release that lacks the Linux node's or the Mac's ragon is not the weekly pre-release.
    for name in ("ragon-aarch64-unknown-linux-gnu.gz", "ragon-aarch64-apple-darwin.gz"):
        lacking = {**good, "assets": [a for a in good["assets"] if a["name"] != name]}
        assert f"v0.9.11-beta.1 lacks {name}" in weekly.verify_problems(
            lacking, "v0.9.10.1", "0.9.11-beta.1"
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


# The release job's steps from the download to the asset check, in their order in release.yml.
RELEASE_STEPS = (
    "Leave the Windows scripts out of a Linux and Mac pre-release",
    "Check the builds' checksums",
    "Name the files as the host publishes them",
    "Write and sign SHA256SUMS",
    "Check the assets against the previous release",
)

# The previous full release's assets (v0.9.10.1), Windows ones among them.
PREVIOUS = (
    "dreamference-0.9.10.1-py3-none-any.whl",
    "install.sh",
    "install.ps1",
    "fit.sh",
    "fit.ps1",
    "ragon-aarch64-unknown-linux-gnu.gz",
    "ragon-aarch64-unknown-linux-gnu.sha256sums",
    "ragon-aarch64-apple-darwin.gz",
    "ragon_0.9.10.1_arm64.deb",
    "ragon-x86_64-pc-windows-msvc.gz",
    "Ragon-Setup-0.9.10.1-x64.exe",
    "ragon-engine-0.9.10.1-windows-gfx1151.zip",
    "SHA256SUMS",
    "SHA256SUMS.sig",
)


def _release_job(tmp_path, extra=()):
    """The release job's directory after download-artifact, for a Linux and Mac 0.9.11-beta.1.

    The python-dist artifact carries install.ps1 and fit.ps1 as release-build.yml makes it.
    """
    job = tmp_path / "job"
    keys = tmp_path / "keys"
    keys.mkdir()
    subprocess.run(
        [
            "ssh-keygen",
            "-q",
            "-t",
            "ed25519",
            "-N",
            "",
            "-C",
            "release",
            "-f",
            str(keys / "release"),
        ],
        check=True,
    )
    (job / "source" / "ragon-rs").mkdir(parents=True)
    (job / "source" / "ragon-rs" / "release-signing.pub").write_text(
        (keys / "release.pub").read_text(encoding="utf-8"), encoding="utf-8"
    )
    (job / "source" / "scripts").mkdir()
    for name in ("release_asset_check.py", "promotion_checksums.py"):
        (job / "source" / "scripts" / name).write_text(
            (ROOT / "scripts" / name).read_text(encoding="utf-8"), encoding="utf-8"
        )
    files = {
        "python-dist": (
            "dreamference-0.9.11b1-py3-none-any.whl",
            "install.sh",
            "install.ps1",
            "fit.sh",
            "fit.ps1",
        ),
        "ragon": (
            "ragon-aarch64-unknown-linux-gnu.gz",
            "ragon-rescue-aarch64-unknown-linux-gnu.gz",
        ),
        "clients": (
            "ragon-rescue-x86_64-unknown-linux-gnu.gz",
            "ragon-aarch64-apple-darwin.gz",
            "ragon-rescue-aarch64-apple-darwin.gz",
            "ragon-rescue-x86_64-apple-darwin.gz",
            "ragon-telemetry-export-aarch64-apple-darwin.gz",
            "ragon-telemetry-export-x86_64-apple-darwin.gz",
        ),
        "deb": ("ragon_0.9.11~beta.1_arm64.deb", "ragon_0.9.11~beta.1_amd64.deb"),
        "engine": ("ragon-engine-macos-arm64-0.9.11-beta.1.tar.gz",),
        "stray": tuple(extra),
    }
    for folder, names in files.items():
        (job / "artifacts" / folder).mkdir(parents=True)
        for name in names:
            (job / "artifacts" / folder / name).write_text(name, encoding="utf-8")
    sums = subprocess.run(
        ["sha256sum", "ragon-aarch64-unknown-linux-gnu.gz"],
        cwd=job / "artifacts" / "ragon",
        capture_output=True,
        text=True,
        check=True,
    )
    (job / "artifacts" / "ragon" / "ragon-aarch64-unknown-linux-gnu.sha256sums").write_text(
        sums.stdout, encoding="utf-8"
    )
    gh = tmp_path / "bin" / "gh"
    gh.parent.mkdir()
    gh.write_text(
        '#!/bin/sh\nif [ "$2" = --paginate ] || [ "$2" = list ]; then echo v0.9.10.1; else printf "%s\\n" '
        + " ".join(PREVIOUS)
        + "; fi\n",
        encoding="utf-8",
    )
    gh.chmod(0o755)
    (tmp_path / "tmp").mkdir()
    env = {
        "PATH": f"{gh.parent}{os.pathsep}{os.environ['PATH']}",
        "HOME": str(tmp_path),
        "TMPDIR": str(tmp_path / "tmp"),
        "GITHUB_REPOSITORY": "test/repo",
        "VERSION": "0.9.11-beta.1",
        "SKIP_RELEASE_NOTES": "true",
        "RELEASE_SIGNING_KEY": (keys / "release").read_text(encoding="utf-8"),
    }
    return job, env


def _run_release(job, env, weekly, names=RELEASE_STEPS, **inputs):
    """Run the named release-job steps in order, as GitHub runs them; the first failure is returned."""
    workflow = _release_workflow()
    declared = workflow[True]["workflow_dispatch"]["inputs"]
    dispatch = weekly.DISPATCH_INPUTS | inputs
    steps = workflow["jobs"]["release"]["steps"]
    for name in names:
        step = _step({"steps": steps}, name)
        assert step.get("env", {}).get("PRERELEASE") in (None, "${{ inputs.prerelease }}")
        run = step["run"].replace("${{ inputs.allow_fewer_assets }}", "false")
        step_inputs = {}
        for key, expression in step.get("env", {}).items():
            if match := re.fullmatch(r"\$\{\{ inputs\.(\w+) \}\}", expression):
                field = match.group(1)
                step_inputs[key] = dispatch.get(field, declared[field].get("default"))
        result = _run_step({"run": run}, job, **env, **step_inputs)
        if result.returncode != 0:
            return name, result
    return None, result


def _published(job):
    return sorted(p.name for p in (job / "artifacts").rglob("*") if p.is_file())


def test_a_linux_and_mac_pre_release_is_signed_without_any_windows_file(tmp_path, weekly):
    job, env = _release_job(tmp_path)
    failed, result = _run_release(job, env, weekly)
    assert failed is None, f"{failed}: {result.stdout}{result.stderr}"
    sums = (job / "SHA256SUMS").read_text(encoding="utf-8")
    assert ".ps1" not in sums and "install.sh" in sums and "fit.sh" in sums
    assert not [n for n in _published(job) if n.endswith(".ps1")]
    assert "ragon_0.9.11.beta.1_arm64.deb" in _published(job)
    # The asset check expected every previous Linux and Mac asset and none of the 5 Windows ones.
    assert "5 Windows assets" in result.stdout


@pytest.mark.parametrize("arch", ["arm64", "amd64"])
def test_a_weekly_release_without_a_desktop_deb_is_stopped(tmp_path, weekly, arch):
    job, env = _release_job(tmp_path)
    (job / "artifacts" / "deb" / f"ragon_0.9.11~beta.1_{arch}.deb").unlink()
    failed, result = _run_release(job, env, weekly)
    assert failed == "Check the assets against the previous release"
    assert f"ragon_0.9.11-beta.1_{arch}.deb" in result.stdout


def test_any_other_windows_file_stops_the_pre_release_before_it_is_published(tmp_path, weekly):
    job, env = _release_job(tmp_path, extra=("Ragon-Setup-0.9.11-beta.1-x64.exe",))
    failed, result = _run_release(job, env, weekly)
    assert failed == "Check the assets against the previous release"
    assert (
        "Windows files in a release built without Windows: Ragon-Setup-0.9.11-beta.1-x64.exe"
        in result.stdout
    )


def test_a_pre_release_without_a_linux_or_mac_asset_is_stopped(tmp_path, weekly):
    job, env = _release_job(tmp_path)
    (job / "artifacts" / "clients" / "ragon-aarch64-apple-darwin.gz").unlink()
    failed, result = _run_release(job, env, weekly)
    assert failed == "Check the assets against the previous release"
    assert "ragon-aarch64-apple-darwin.gz" in result.stdout


@pytest.mark.parametrize(("prerelease", "build_windows"), [("false", "true"), ("true", "true")])
def test_a_release_with_windows_keeps_and_signs_its_powershell_scripts(
    tmp_path, weekly, prerelease, build_windows
):
    job, env = _release_job(tmp_path)
    steps = RELEASE_STEPS[:4]
    failed, result = _run_release(
        job, env, weekly, steps, prerelease=prerelease, build_windows=build_windows
    )
    assert failed is None, f"{failed}: {result.stdout}{result.stderr}"
    sums = (job / "SHA256SUMS").read_text(encoding="utf-8")
    assert "install.ps1" in sums and "fit.ps1" in sums


def test_a_full_release_still_needs_every_windows_asset(tmp_path, weekly):
    job, env = _release_job(tmp_path)
    failed, result = _run_release(job, env, weekly, prerelease="false", build_windows="false")
    assert failed == "Check the assets against the previous release"
    assert "windows-gfx1151.zip" in result.stdout


def test_ragon_update_refuses_a_latest_answer_that_is_a_pre_release():
    """The Rust unit test is `a_pre_release_or_a_draft_is_never_offered_as_an_update`; this pins the call."""
    source = (ROOT / "ragon-rs" / "src" / "update.rs").read_text(encoding="utf-8")
    # Only the end-to-end tests' own source may offer one; the updater people run never does.
    start = source.index("fn github() -> anyhow::Result<Self> {")
    github = source[start:].split("\n    }\n", 1)[0]
    assert "api: api_base()" in github and "offer_prerelease: false" in github
    assert "update_release_from(ReleaseSource::github()?)" in source
    fetch = source.index('format!("{}repos/{repo}/releases/latest", source.api)')
    guard = source.index("if !source.offer_prerelease && !offered_as_update(&release)", fetch)
    use = source.index("let latest = tag.trim_start_matches('v');", fetch)
    assert fetch < guard < use


def test_a_quality_file_that_is_not_a_verdict_object_is_bad_input_not_a_crash(
    weekly, tmp_path, capsys
):
    path = tmp_path / "verdict.json"
    path.write_text("[]", encoding="utf-8")
    github = FakeGitHub({})
    assert weekly.main(["--quality", str(path), "--quality-sha", HEAD], github) == 2
    assert "ERROR" in capsys.readouterr().out
    assert github.calls == []
