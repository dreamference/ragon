"""The release adds each desk archive's checksum to its target's sums, and drops one with no client.

The `run` script of release.yml's "Add the desk archives to the per-target sums" step is taken from
the workflow and run by bash over an artifacts folder, as the publish job runs it.
"""

import shutil
import subprocess
import sys
from pathlib import Path

import pytest
import yaml

ROOT = Path(__file__).resolve().parent.parent
STEP = "Add the desk archives to the per-target sums"

pytestmark = pytest.mark.skipif(
    sys.platform == "win32" or shutil.which("bash") is None, reason="needs bash"
)


def _steps() -> list[tuple[str, dict]]:
    jobs = yaml.safe_load((ROOT / ".github" / "workflows" / "release.yml").read_text("utf-8"))[
        "jobs"
    ]
    return [(job, step) for job, body in jobs.items() for step in body.get("steps", [])]


def test_the_desk_sums_are_added_before_the_sums_are_signed():
    steps = _steps()
    names = [step.get("name") for _, step in steps]
    added, signed = names.index(STEP), names.index("Write and sign SHA256SUMS")
    assert steps[added][0] == steps[signed][0] and added < signed
    assert "if" not in steps[added][1]


def test_a_fragment_is_appended_and_an_archive_with_no_client_is_removed(tmp_path):
    script = next(step["run"] for _, step in _steps() if step.get("name") == STEP)
    artifacts = tmp_path / "artifacts"
    artifacts.mkdir()
    with_client, without = "x86_64-unknown-linux-gnu", "aarch64-apple-darwin"
    sums = artifacts / f"ragon-{with_client}.sha256sums"
    sums.write_text("aaa  ragon.gz\n")
    for target, digest in ((with_client, "bbb"), (without, "ccc")):
        (artifacts / f"ragon-desk-{target}.tar.zst").write_bytes(b"desk")
        (artifacts / f"ragon-desk-{target}.sha256").write_text(
            f"{digest}  ragon-desk-{target}.tar.zst\n"
        )

    # GitHub runs a `run` step with `bash -e`.
    done = subprocess.run(
        ["bash", "--noprofile", "--norc", "-eo", "pipefail", "-c", script],
        cwd=tmp_path,
        capture_output=True,
        text=True,
    )

    assert done.returncode == 0, done.stderr
    assert sums.read_text() == f"aaa  ragon.gz\nbbb  ragon-desk-{with_client}.tar.zst\n"
    assert sorted(path.name for path in artifacts.iterdir()) == [
        f"ragon-desk-{with_client}.tar.zst",
        f"ragon-{with_client}.sha256sums",
    ]
    assert f"No client for {without}" in done.stdout
