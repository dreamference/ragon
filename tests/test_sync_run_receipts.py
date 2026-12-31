"""Issue run scripts must execute a named test and identify the issue in their receipt."""

import os
import shutil
import subprocess
from pathlib import Path

import pytest


@pytest.mark.skipif(os.name == "nt", reason="the sync fixtures use a Unix shell")
@pytest.mark.parametrize("issue", [4901, 4909, 4912])
@pytest.mark.parametrize("matched", [False, True])
def test_sync_run_receipt(tmp_path, issue, matched):
    root = Path(__file__).resolve().parents[1]
    # Give the script a small committed fixture to export on each parametrized run.
    source = root
    root = tmp_path / "source"
    (root / "ragon-rs").mkdir(parents=True)
    (root / "ragon-rs/Cargo.toml").write_text("")
    (root / "runs").mkdir()
    for script in {4901, issue}:
        shutil.copyfile(source / "runs" / f"{script}.sh", root / "runs" / f"{script}.sh")
    subprocess.run(["git", "init", "-q", root], check=True)
    subprocess.run(["git", "add", "."], cwd=root, check=True)
    subprocess.run(
        [
            "git",
            "-c",
            "user.name=fixture",
            "-c",
            "user.email=fixture@example.invalid",
            "-c",
            "commit.gpgsign=false",
            "commit",
            "-qm",
            "fixture",
        ],
        cwd=root,
        check=True,
    )
    cargo = tmp_path / "cargo"
    cargo.write_text(
        '#!/bin/sh\nfor name do :; done\necho "test $name ... ok"\n'
        if matched
        else '#!/bin/sh\necho "running 0 tests"\n'
    )
    cargo.chmod(0o700)
    env = {**os.environ, "PATH": f"{tmp_path}:{os.environ['PATH']}"}
    result = subprocess.run(
        ["bash", str(root / "runs" / f"{issue}.sh")],
        capture_output=True,
        text=True,
        env=env,
        check=False,
    )
    assert (result.returncode == 0) == matched, result.stderr
    status = "PASS" if matched else "FAIL"
    assert result.stdout.splitlines()[-1].startswith(f"RUN-RESULT issue={issue} result={status} ")


@pytest.mark.parametrize("issue", [4901, 4909, 4912])
def test_sync_run_declares_placement(issue):
    script = Path(__file__).resolve().parents[1] / "runs" / f"{issue}.sh"
    header = []
    for line in script.read_text().splitlines()[1:]:
        if not line.startswith("#"):
            break
        header.extend(line.removeprefix("#").split())
    assert "needs=none" in header
    platforms = next(field for field in header if field.startswith("platform="))
    assert set(platforms.removeprefix("platform=").split(",")) == {"linux", "mac"}
    # The placer refuses a script in which no command names the receipt line.
    assert any(
        "RUN-RESULT" in line for line in script.read_text().splitlines() if not line.startswith("#")
    )


@pytest.mark.skipif(os.name == "nt", reason="the sync fixtures use a Unix shell")
@pytest.mark.parametrize("issue", [4901, 4909, 4912])
def test_sync_run_receipt_names_a_mac_as_the_placer_does(tmp_path, issue):
    source = Path(__file__).resolve().parents[1]
    root = tmp_path / "source"
    (root / "runs").mkdir(parents=True)
    for script in {4901, issue}:
        shutil.copyfile(source / "runs" / f"{script}.sh", root / "runs" / f"{script}.sh")
    subprocess.run(["git", "init", "-q", root], check=True)
    subprocess.run(
        [
            "git",
            "-c",
            "user.name=fixture",
            "-c",
            "user.email=fixture@example.invalid",
            "-c",
            "commit.gpgsign=false",
            "commit",
            "-qm",
            "fixture",
            "--allow-empty",
        ],
        cwd=root,
        check=True,
    )
    uname = tmp_path / "uname"
    uname.write_text("#!/bin/sh\necho Darwin\n")
    uname.chmod(0o700)
    # The receipt is under test, not the checks: stop at the first one.
    cargo = tmp_path / "cargo"
    cargo.write_text("#!/bin/sh\nexit 1\n")
    cargo.chmod(0o700)
    env = {**os.environ, "PATH": f"{tmp_path}:{os.environ['PATH']}"}
    result = subprocess.run(
        ["bash", str(root / "runs" / f"{issue}.sh")],
        capture_output=True,
        text=True,
        env=env,
        check=False,
    )
    assert f"RUN-RESULT issue={issue} result=FAIL platform=mac " in result.stdout
