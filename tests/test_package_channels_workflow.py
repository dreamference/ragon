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


def test_the_install_check_runs_by_hand_on_clean_hosted_machines_without_secrets() -> None:
    """A clean machine per system and processor, and nothing it could publish with."""
    assert set(CHANNELS[True]) == {"workflow_dispatch"}
    assert CHANNELS["permissions"] == {"contents": "read"}
    assert "secrets." not in (WORKFLOWS / "package-channels.yml").read_text(encoding="utf-8")
    runners = {name: job["strategy"]["matrix"]["runner"] for name, job in JOBS.items()}
    assert runners == {
        "homebrew": ["macos-15", "macos-15-intel"],
        "scoop": ["windows-2025", "windows-11-arm"],
    }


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
