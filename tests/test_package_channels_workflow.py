"""The package channels: a refused upload never fails a release, and the install check stays real."""

import hashlib
import subprocess
import sys
from pathlib import Path

import pytest
import yaml

ROOT = Path(__file__).resolve().parents[1]
WORKFLOWS = ROOT / ".github" / "workflows"
CHANNELS = yaml.safe_load((WORKFLOWS / "package-channels.yml").read_text(encoding="utf-8"))
JOBS = CHANNELS["jobs"]


def step(job: str, start: str) -> str:
    """The one script of a job whose step name starts with these words."""
    (script,) = [s["run"] for s in JOBS[job]["steps"] if s.get("name", "").startswith(start)]
    return script


def test_a_refused_channel_upload_leaves_the_release_job_green() -> None:
    """The later jobs need `release` to succeed, and the release is already public by then."""
    release = yaml.safe_load((WORKFLOWS / "release.yml").read_text(encoding="utf-8"))
    steps = release["jobs"]["release"]["steps"]
    names = [s.get("name") for s in steps]
    channels = ["Publish Homebrew formula", "Publish Scoop manifest"]
    assert names[-2:] == channels
    assert [s.get("continue-on-error") for s in steps[-2:]] == [True, True]
    assert not any("continue-on-error" in s for s in steps[:-2])


def test_the_install_check_runs_on_clean_hosted_machines_without_secrets() -> None:
    """A clean machine per system and processor, and nothing it could publish with."""
    assert set(CHANNELS[True]) == {"workflow_dispatch", "workflow_call"}
    assert CHANNELS["permissions"] == {"contents": "read"}
    assert "secrets." not in (WORKFLOWS / "package-channels.yml").read_text(encoding="utf-8")
    runners = {name: job["strategy"]["matrix"]["runner"] for name, job in JOBS.items()}
    assert runners == {
        "homebrew": ["macos-15", "macos-15-intel"],
        "scoop": ["windows-2025", "windows-11-arm"],
        "winget": ["windows-2025"],
    }


def test_a_published_stable_release_is_installed_from_its_channels() -> None:
    """The release calls the check itself, with the release before it to upgrade from."""
    triggers = CHANNELS[True]
    assert set(triggers) == {"workflow_dispatch", "workflow_call"}
    assert triggers["workflow_call"]["inputs"] == triggers["workflow_dispatch"]["inputs"]
    release = yaml.safe_load((WORKFLOWS / "release.yml").read_text(encoding="utf-8"))["jobs"]
    call = release["package-channels"]
    assert call["uses"] == "./.github/workflows/package-channels.yml"
    assert call["needs"] == ["previous-package-release"]
    lookup = release["previous-package-release"]
    assert lookup["needs"] == ["release", "promote"]
    assert call["permissions"] == {"contents": "read"} and "secrets" not in call
    for condition in (
        "needs.release.result == 'success'",
        "needs.promote.result == 'success'",
        "!inputs.draft",
        "!inputs.prerelease",
        "!contains(inputs.version, '-')",
    ):
        assert condition in lookup["if"], condition
    assert call["with"] == {
        "version": "${{ inputs.version }}",
        "previous": "${{ needs.previous-package-release.outputs.previous }}",
    }


@pytest.mark.skipif(sys.platform == "win32", reason="runs a step of an Ubuntu job")
@pytest.mark.parametrize("case", ["valid", "missing", "old-head", "old-version", "skipped"])
def test_the_release_requires_this_candidates_amd_install(case: str) -> None:
    jobs = yaml.safe_load((WORKFLOWS / "release.yml").read_text(encoding="utf-8"))["jobs"]
    (gate,) = [s for s in jobs["validate"]["steps"] if s.get("name") == "Require AMD install proof"]
    assert gate["if"] == "${{ !inputs.draft }}"
    assert (
        jobs["build"]["with"]["display_version"]
        == "${{ needs.validate.outputs.candidate_display }}"
    )
    assert "validate" in jobs["release"]["needs"]
    head = "a" * 40
    version = "0.9.13"
    receipt = (
        "AMD_LINUX_RELEASE_RECEIPT PASS "
        f"version={'0.9.12' if case == 'old-version' else version} "
        f"head={'b' * 40 if case == 'old-head' else head} "
        f"install={'skipped' if case == 'skipped' else 'ok'}"
    )
    result = subprocess.run(
        ["bash", "-e", "-c", gate["run"]],
        env={
            "VERSION": version,
            "GITHUB_SHA": head,
            "AMD_RECEIPT": receipt if case != "missing" else "",
        },
        capture_output=True,
        text=True,
        timeout=30,
        check=False,
    )
    assert (result.returncode == 0) == (case == "valid"), result.stdout + result.stderr


@pytest.mark.skipif(sys.platform == "win32", reason="runs a step of an Ubuntu job")
@pytest.mark.parametrize(
    ("published", "previous"),
    [
        ("v0.9.12 v0.9.11.1 v0.9.11", "0.9.12"),
        ("v0.9.13 v0.9.12 v0.9.9", "0.9.12"),  # the job again, after the release is published
        ("v0.9.14 v0.9.9 v0.9.12.1 v0.9.12", "0.9.12.1"),  # a patch of an older line
        ("", ""),
    ],
)
def test_the_release_names_the_stable_release_before_it(
    tmp_path: Path, published: str, previous: str
) -> None:
    release = yaml.safe_load((WORKFLOWS / "release.yml").read_text(encoding="utf-8"))
    job = release["jobs"]["previous-package-release"]
    assert job["outputs"] == {"previous": "${{ steps.previous.outputs.version }}"}
    (script,) = [s["run"] for s in job["steps"] if s.get("id") == "previous"]
    gh = tmp_path / "gh"
    gh.write_text(
        "#!/bin/bash\n"
        '[[ "$*" == "api --paginate repos/x/y/releases?per_page=100 --jq "* ]] || exit 1\n'
        f"for tag in {published}; do echo $tag; done\n",
        encoding="utf-8",
    )
    gh.chmod(0o755)
    output = tmp_path / "output"
    subprocess.run(
        ["bash", "-e", "-c", script],
        env={
            "PATH": f"{tmp_path}:/usr/bin:/bin",
            "TAG": "v0.9.13",
            "GITHUB_REPOSITORY": "x/y",
            "GITHUB_OUTPUT": str(output),
        },
        check=True,
        timeout=60,
    )
    assert output.read_text(encoding="utf-8") == f"version={previous}\n"


def test_winget_installs_runs_and_removes_what_the_release_submits() -> None:
    """The manifests come from the publication's own script, over the sums this job verified."""
    steps = JOBS["winget"]["steps"]
    names = [s.get("name", "") for s in steps]
    assert names[1:] == [
        "Fetch and verify the signed checksums",
        "Generate WinGet manifests from the published release",
        "The manifests use the verified checksums",
        "Install, run and remove with WinGet",
    ]
    fetch = step("winget", "Fetch and verify")
    assert 'version="$VERSION"' in fetch and "PREVIOUS" not in fetch
    assert "ssh-keygen -Y verify" in fetch
    release = yaml.safe_load((WORKFLOWS / "release.yml").read_text(encoding="utf-8"))
    (published,) = [s for s in release["jobs"]["winget"]["steps"] if s.get("name") == names[2]]
    assert steps[2]["run"] == published["run"]
    assert step("winget", "The manifests use") == 'cmp SHA256SUMS "sums-$VERSION/SHA256SUMS"'
    assert not any("continue-on-error" in s or "if" in s for s in steps)
    script = step("winget", "Install, run")
    order = [
        script.index(part)
        for part in (
            "winget install --manifest winget-manifests",
            "resources\\ragon.exe') --version",
            'throw "expected $env:VERSION',
            "winget uninstall --id Dreamference.Ragon --exact",
            "throw 'Ragon is still there after the uninstall'",
        )
    ]
    assert order == sorted(order)
    # A program's failure does not stop PowerShell: each call is checked.
    assert script.count("if ($LASTEXITCODE)") == script.count("winget ") + 1


@pytest.mark.skipif(sys.platform == "win32", reason="runs the POSIX fetch-and-verify bash step")
def test_the_sums_are_checked_before_anything_is_generated_from_them(tmp_path: Path) -> None:
    """Run the step with a recorded download whose signature is not one of ours."""
    script = step("homebrew", "Fetch and verify")
    assert script == step("scoop", "Fetch and verify")
    for job, use in (("homebrew", "Install, run"), ("scoop", "Generate the manifests")):
        names = [s.get("name", "") for s in JOBS[job]["steps"]]
        fetch = next(i for i, name in enumerate(names) if name.startswith("Fetch and verify"))
        assert fetch < next(i for i, name in enumerate(names) if name.startswith(use))

    keys = tmp_path / "ragon-rs"
    keys.mkdir()
    subprocess.run(
        ["ssh-keygen", "-q", "-t", "ed25519", "-N", "", "-C", "", "-f", tmp_path / "ours"],
        check=True,
    )
    (keys / "release-signing.pub").write_bytes((tmp_path / "ours.pub").read_bytes())
    signed = tmp_path / "SHA256SUMS"
    (tmp_path / "scripts").symlink_to(ROOT / "scripts")
    program = f"{'1' * 64}  ragon-x86_64-apple-darwin.gz\n"
    of_target = tmp_path / "ragon-x86_64-apple-darwin.sha256sums"
    of_target.write_text(program, encoding="utf-8")
    listed = hashlib.sha256(of_target.read_bytes()).hexdigest()
    signed.write_text(f"{listed}  {of_target.name}\n", encoding="utf-8")
    subprocess.run(
        ["ssh-keygen", "-q", "-Y", "sign", "-f", "ours", "-n", "ragon-release", signed.name],
        cwd=tmp_path,
        check=True,
    )
    gh = tmp_path / "gh"
    gh.write_text(
        '#!/bin/bash\nmkdir -p "$7"\ncp *SUMS *SUMS.sig *.sha256sums "$7"\n', encoding="utf-8"
    )
    gh.chmod(0o755)

    def run() -> int:
        return subprocess.run(
            ["bash", "--noprofile", "--norc", "-eo", "pipefail", "-c", script],
            cwd=tmp_path,
            env={"PATH": f"{tmp_path}:/usr/bin:/bin", "VERSION": "0.9.12", "PREVIOUS": "0.9.11"},
            capture_output=True,
            check=False,
        ).returncode

    assert run() == 0
    assert (tmp_path / "sums-0.9.11" / "SHA256SUMS").exists()
    # The programs a package installs are named by their target's list alone.
    assert program in (tmp_path / "sums-0.9.12" / "every-file").read_text(encoding="utf-8")
    of_target.write_text(program.replace("1", "2", 1), encoding="utf-8")
    assert run() != 0
    of_target.write_text(program, encoding="utf-8")
    assert run() == 0
    signed.write_text("two  ragon.gz\n", encoding="utf-8")
    assert run() != 0
