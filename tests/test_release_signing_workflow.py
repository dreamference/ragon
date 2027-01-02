"""The release job's signing (specs/DREAMFERENCE_RELEASE_SIGNING.md §1, §4, §5).

The workflow's shape is asserted, and its "Write and sign SHA256SUMS" step runs as GitHub runs it
(`bash -eo pipefail`) in a folder laid out like the job's, with session keys from ssh-keygen,
never the release key. Nothing is uploaded: the publishing step is never run.
"""

import hashlib
import json
import os
import re
import subprocess
from pathlib import Path

import pytest
import yaml

ROOT = Path(__file__).resolve().parent.parent
WORKFLOWS = ROOT / ".github" / "workflows"
ATTEST = "actions/attest-build-provenance@4d101475d8b20a2381f78447822ac1eab6504dd8"
SIGN_STEP = "Write and sign SHA256SUMS"
TARGET = "aarch64-unknown-linux-gnu"


def workflow(name="release.yml"):
    return yaml.safe_load((WORKFLOWS / name).read_text(encoding="utf-8"))


def release_steps():
    return workflow()["jobs"]["release"]["steps"]


def step(name):
    return next(s for s in release_steps() if s.get("name") == name)


@pytest.fixture(scope="module")
def keys(tmp_path_factory):
    folder = tmp_path_factory.mktemp("keys")
    for name in ("release", "next", "attacker"):
        subprocess.run(
            ["ssh-keygen", "-q", "-t", "ed25519", "-N", "", "-C", name, "-f", str(folder / name)],
            check=True,
        )
    return folder


def endorse(keys, public, signer, namespace="ragon-release-key"):
    """`ssh-keygen -Y sign` of a key file, as §5 step 2 does."""
    subprocess.run(
        ["ssh-keygen", "-q", "-Y", "sign", "-f", str(keys / signer), "-n", namespace, str(public)],
        check=True,
        capture_output=True,
    )


def run_sign_step(tmp_path, keys, secret, transition=None, more=()):
    """Runs the step in `tmp_path/job` as GitHub runs it.

    The trusted key file is checked out under source/, the builds' files are under artifacts/ (in
    subfolders, as merge-multiple leaves them).
    """
    job = tmp_path / "job"
    (job / "source" / "ragon-rs").mkdir(parents=True)
    (job / "source" / "ragon-rs" / "release-signing.pub").write_text(
        "# the trusted keys\n" + (keys / "release.pub").read_text(encoding="utf-8"),
        encoding="utf-8",
    )
    if transition:
        signer, new_key = transition
        public = job / "source" / "ragon-rs" / "release-key-transition.pub"
        public.write_text((keys / f"{new_key}.pub").read_text(encoding="utf-8"), encoding="utf-8")
        endorse(keys, public, signer)
    (job / "source" / "scripts").symlink_to(ROOT / "scripts")
    (job / "artifacts" / "ragon").mkdir(parents=True)
    (job / "artifacts" / "ragon" / f"ragon-{TARGET}.gz").write_bytes(b"ragon")
    (job / "artifacts" / "ragon" / f"ragon-{TARGET}.sha256sums").write_text(
        f"{hashlib.sha256(b'ragon').hexdigest()}  ragon-{TARGET}.gz\n", encoding="utf-8"
    )
    for name in more:
        (job / "artifacts" / name).write_bytes(b"x")
    (job / "artifacts" / "deb").mkdir()
    (job / "artifacts" / "deb" / "ragon_9.9.9_arm64.deb").write_bytes(b"deb")
    (job / "artifacts" / "install.sh").write_text("#!/bin/sh\n", encoding="utf-8")
    temp = tmp_path / "tmp"
    temp.mkdir()
    env = {
        "PATH": os.environ["PATH"],
        "HOME": str(tmp_path),
        "TMPDIR": str(temp),
        "RELEASE_SIGNING_KEY": (keys / secret).read_text(encoding="utf-8") if secret else "",
    }
    result = subprocess.run(
        ["bash", "--noprofile", "--norc", "-eo", "pipefail", "-c", step(SIGN_STEP)["run"]],
        cwd=job,
        env=env,
        capture_output=True,
        text=True,
        timeout=60,
        check=False,
    )
    return job, temp, result


def verifies(job, keys, key, name="SHA256SUMS", namespace="ragon-release"):
    signers = job / "signers"
    signers.write_text(
        "ragon-release "
        + " ".join((keys / f"{key}.pub").read_text(encoding="utf-8").split()[:2])
        + "\n",
        encoding="utf-8",
    )
    with (job / name).open("rb") as message:
        return (
            subprocess.run(
                [
                    "ssh-keygen",
                    "-Y",
                    "verify",
                    "-f",
                    str(signers),
                    "-I",
                    "ragon-release",
                    "-n",
                    namespace,
                    "-s",
                    str(job / f"{name}.sig"),
                ],
                stdin=message,
                capture_output=True,
                check=False,
            ).returncode
            == 0
        )


def test_the_release_job_alone_holds_the_key_and_the_attestation_rights():
    jobs = workflow()["jobs"]
    assert jobs["release"]["environment"] == "release"
    # winget (#945) enters the environment for its own token; it gets no other secret and no right.
    assert [name for name, job in jobs.items() if "environment" in job] == ["release", "winget"]
    winget = json.dumps(jobs["winget"])
    assert set(re.findall(r"secrets\.(\w+)", winget)) == {"WINGET_TOKEN"}
    assert "permissions" not in jobs["winget"]
    assert jobs["release"]["permissions"] == {
        # The rehearsal's run and packages (tracker #6896); reading only.
        "actions": "read",
        "contents": "write",
        "id-token": "write",
        "attestations": "write",
    }
    assert workflow()["permissions"] == {"contents": "read"}
    for name, job in jobs.items():
        if name == "promote":
            assert job["uses"] == "./.github/workflows/release-promote.yml"
            assert "steps" not in job
            assert job["secrets"] == {"RELEASE_SIGNING_KEY": "${{ secrets.RELEASE_SIGNING_KEY }}"}
        elif name != "release":
            assert not {"id-token", "attestations"} & set(job.get("permissions") or {}), name
    build = (WORKFLOWS / "release-build.yml").read_text(encoding="utf-8")
    assert "id-token" not in build and "attestations:" not in build
    holders = [s.get("name") for s in release_steps() if "RELEASE_SIGNING_KEY" in json.dumps(s)]
    assert holders == [SIGN_STEP]
    assert step(SIGN_STEP)["env"] == {"RELEASE_SIGNING_KEY": "${{ secrets.RELEASE_SIGNING_KEY }}"}


def test_sums_are_checked_then_signed_then_attested_then_published():
    names = [s.get("name") for s in release_steps()]
    order = [
        "Check the builds' checksums",
        SIGN_STEP,
        "Attest build provenance",
        "Publish GitHub release",
    ]
    assert [name for name in names if name in order] == order
    attest = step("Attest build provenance")
    assert attest["uses"] == ATTEST
    assert attest["with"] == {"subject-checksums": "attested.sha256"}
    assert "files+=(SHA256SUMS{,.sig,.digest,.digest.sig})" in step("Publish GitHub release")["run"]


def test_a_dispatch_publishes_unless_it_asks_for_a_draft():
    inputs = workflow().get("on", workflow().get(True))["workflow_dispatch"]["inputs"]
    assert inputs["draft"]["default"] is False


def test_the_step_signs_every_file_and_attests_them_with_the_signature(tmp_path, keys):
    job, temp, result = run_sign_step(tmp_path, keys, "release")
    assert result.returncode == 0, result.stdout + result.stderr
    assert verifies(job, keys, "release")
    assert not verifies(job, keys, "attacker")
    listed = {
        line.split()[1] for line in (job / "SHA256SUMS").read_text(encoding="utf-8").splitlines()
    }
    # The program is in its target's list, which this one names.
    assert listed == {f"ragon-{TARGET}.sha256sums", "ragon_9.9.9_arm64.deb", "install.sh"}
    attested = {
        line.split()[1]
        for line in (job / "attested.sha256").read_text(encoding="utf-8").splitlines()
    }
    signed = {"SHA256SUMS", "SHA256SUMS.sig", "SHA256SUMS.digest", "SHA256SUMS.digest.sig"}
    assert attested == listed | {f"ragon-{TARGET}.gz"} | signed
    # What install.ps1 compares, byte for byte (#5370), signed as nothing but a digest.
    digest = hashlib.sha256((job / "SHA256SUMS").read_bytes()).hexdigest()
    assert (job / "SHA256SUMS.digest").read_bytes() == f"{digest}  SHA256SUMS\n".encode()
    assert verifies(job, keys, "release", "SHA256SUMS.digest", "ragon-release-digest")
    assert not verifies(job, keys, "release", "SHA256SUMS.digest")
    assert not verifies(job, keys, "attacker", "SHA256SUMS.digest", "ragon-release-digest")
    # The key was on disk only for the signing call.
    for file in temp.rglob("*"):
        assert not file.is_file() or b"PRIVATE KEY" not in file.read_bytes(), file


def test_a_list_over_8192_bytes_stops_the_release_before_anything_is_signed(tmp_path, keys):
    """The ssh-keygen of Windows never returns for a longer one (tracker #5356)."""
    more = [f"another-file-of-the-release-{n:03}.bin" for n in range(90)]
    job, _, result = run_sign_step(tmp_path, keys, "release", more=more)
    assert result.returncode != 0
    assert "Above 8192 every signed install on Windows hangs" in result.stdout + result.stderr
    assert not (job / "SHA256SUMS.sig").exists()
    assert not (job / "attested.sha256").exists()


def test_the_release_job_checks_out_every_script_it_runs():
    text = json.dumps(release_steps())
    checkout = next(s for s in release_steps() if s.get("with", {}).get("path") == "source")
    fetched = set(checkout["with"]["sparse-checkout"].split())
    assert set(re.findall(r"source/(scripts/[\w.]+)", text)) <= fetched


def test_a_missing_secret_stops_the_release_before_anything_is_signed(tmp_path, keys):
    job, _, result = run_sign_step(tmp_path, keys, None)
    assert result.returncode != 0
    assert "The RELEASE_SIGNING_KEY secret is not set" in result.stdout
    assert not (job / "SHA256SUMS.sig").exists()
    assert not (job / "attested.sha256").exists()


def test_a_secret_that_is_not_a_release_key_stops_the_release(tmp_path, keys):
    job, _, result = run_sign_step(tmp_path, keys, "attacker")
    assert result.returncode != 0
    assert "RELEASE_SIGNING_KEY is not a release key" in result.stdout
    assert not (job / "attested.sha256").exists()


def test_after_a_rotation_the_new_key_signs_and_the_transition_ships(tmp_path, keys):
    job, _, result = run_sign_step(tmp_path, keys, "next", transition=("release", "next"))
    assert result.returncode == 0, result.stdout + result.stderr
    assert verifies(job, keys, "next")
    listed = {
        line.split()[1] for line in (job / "SHA256SUMS").read_text(encoding="utf-8").splitlines()
    }
    assert {"release-key-transition.pub", "release-key-transition.pub.sig"} <= listed


def test_a_transition_the_trusted_key_did_not_sign_stops_the_release(tmp_path, keys):
    job, _, result = run_sign_step(tmp_path, keys, "attacker", transition=("attacker", "attacker"))
    assert result.returncode != 0
    # The endorsement is what fails, before the checksums' signature is even checked.
    assert "Could not verify signature" in result.stdout + result.stderr
    assert "not a release key" not in result.stdout
    assert not (job / "attested.sha256").exists()
