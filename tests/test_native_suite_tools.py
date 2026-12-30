"""Check that the Darwin suite recognizes the tests that require Linux helpers."""

import subprocess
import sys
from pathlib import Path

import pytest

ROOT = Path(__file__).resolve().parents[1]


@pytest.mark.skipif(sys.platform != "darwin", reason="checks the native Darwin test selection")
@pytest.mark.xfail(strict=True, reason="bug #5680: the native suite runs Linux helper tests")
@pytest.mark.parametrize(
    ("target", "reason"),
    [
        (
            "tests/test_advisor_quality_spark.py::test_one_hold_gives_every_answer_and_the_night_reads_them",
            "the Spark fixture requires Linux",
        ),
        (
            "tests/test_release_build_code_index_gate.py::test_the_install_step_stops_without_a_jdk",
            "the step runs on Linux only",
        ),
        (
            "tests/test_desktop_qa_release_tag.py::"
            "test_the_lan_leg_confirms_the_primary_by_name_and_retries_a_missed_browse",
            "the desktop exec leg requires Linux",
        ),
        (
            "tests/test_port_claim.py::test_a_front_that_serves_goes_on_when_its_new_link_port_is_taken",
            "the cluster root helper requires flock",
        ),
    ],
    ids=("spark", "bwrap", "timeout", "root-helper"),
)
def test_native_suite_skips_linux_helpers(tmp_path: Path, target: str, reason: str) -> None:
    """Run the actual test and check that its Linux prerequisite skips execution."""
    done = subprocess.run(
        [
            sys.executable,
            "-m",
            "pytest",
            "-q",
            "-rs",
            "-o",
            "addopts=",
            f"--basetemp={tmp_path / 'nested'}",
            target,
        ],
        cwd=ROOT,
        capture_output=True,
        text=True,
        timeout=120,
        check=False,
    )
    assert done.returncode == 0 and reason in done.stdout, done.stdout + done.stderr
    assert "1 skipped" in done.stdout, done.stdout
