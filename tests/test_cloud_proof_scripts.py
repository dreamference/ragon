"""The cloud-task box proofs (T16 and row 4's native sandboxes) in their dry-run form.

The real runs need two nodes, a Mac and a Windows node; here the scripts only print what they
would run, so their argument checks, phases and record format stay sound between box holds.
"""

import shutil
import subprocess
import sys
from pathlib import Path

import pytest

ROOT = Path(__file__).resolve().parents[1]
T16 = ROOT / "scripts" / "cloud_proof" / "t16.sh"
ROW4 = ROOT / "scripts" / "cloud_proof" / "row4_sandbox_probe.py"
NODES = ("node-one.example", "node-two.example")
needs_bash = pytest.mark.skipif(
    sys.platform == "win32" or shutil.which("bash") is None, reason="the T16 driver is bash"
)


def t16(tmp_path, *extra):
    return subprocess.run(
        ["bash", str(T16), "--primary", NODES[0], "--secondary", NODES[1], *extra],
        capture_output=True, text=True, timeout=60, cwd=tmp_path, check=False,
    )  # fmt: skip


@needs_bash
def test_t16_dry_run_walks_every_phase_and_records_roles_not_hosts(tmp_path):
    out = tmp_path / "out"
    done = t16(tmp_path, "--repo", "https://forge.example/t/p.git", "--dry-run", "--out", str(out),
               "--primary-down", "a", "--primary-up", "b", "--secondary-down", "c",
               "--secondary-up", "d")  # fmt: skip
    assert done.returncode == 0, done.stderr
    record = (out / "results.txt").read_text()
    verdicts = [line.split()[1] for line in record.splitlines()]
    assert set(verdicts) == {"start", "DRY", "end"}
    assert not any(node in record for node in NODES)
    for role in ("primary", "secondary", "client"):
        assert f"[dry-run] {role}: " in done.stderr
    assert "ragon cloud exec --env env_dryrun" in done.stderr
    assert "ragon apply task_dryrun" in done.stderr and "ragon-admin cloud off" in done.stderr


@needs_bash
@pytest.mark.parametrize(
    ("extra", "message"),
    [
        (["--phase", "run"], "--repo is required"),
        (["--repo", "x", "--phase", "nope"], "t16.sh --primary"),
    ],
)
def test_t16_refuses_missing_or_odd_arguments(tmp_path, extra, message):
    done = t16(tmp_path, *extra)
    assert done.returncode == 2 and message in done.stderr


@pytest.mark.parametrize("platform", ["darwin", "win32"])
def test_row4_probe_dry_run_lists_its_probes_and_runs_nothing(tmp_path, platform):
    out = tmp_path / "row4.txt"
    argv = [sys.executable, str(ROW4), "--platform", platform, "--dry-run", "--out", str(out),
            "--ragon", "/opt/ragon/bin/ragon", "--windows-evidence"]  # fmt: skip
    done = subprocess.run(argv, capture_output=True, text=True, timeout=60, check=False)
    assert done.returncode == 0, done.stderr
    lines = out.read_text().splitlines()
    assert lines and all(line.split()[1] == "DRY" for line in lines)
    names = {line.split()[2] for line in lines}
    if platform == "darwin":
        assert {"write-user-home", "read-user-home", "net-outside", "net-model-port"} <= names
        assert "sandbox-exec" in done.stdout and str(Path.home()) not in done.stdout
    else:
        assert {"windows-gate", "net-outside", "read-user-home"} <= names
