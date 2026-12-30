"""The packages of a release carry one engine: Linux images, Windows zip, Mac tarball, Spark Advisor program."""

import json
import subprocess
from pathlib import Path

import pytest

from dreamference.hardware import model_matrix_registry as registry

ROOT = Path(__file__).resolve().parents[1]
MAC = json.loads((ROOT / ".github/release-engine-macos.json").read_text(encoding="utf-8"))
WINDOWS = json.loads((ROOT / ".github/release-engine-windows.json").read_text(encoding="utf-8"))
ADVISOR = json.loads((ROOT / ".github/release-advisor-spark.json").read_text(encoding="utf-8"))
COMMITS = {
    "spark": registry.QWEN38_RAGON_ENGINE_COMMIT,
    "amd-linux": registry.QWEN38_RAGON_HIP_ENGINE_COMMIT,
    "macos": MAC["engine_commit"],
    "windows": WINDOWS["engine_commit"],
    "spark advisor": ADVISOR["engine_commit"],
}
# Every hash a release checks a package by. All zeros stands for a package that is not built yet.
HASHES = {
    "spark image": registry.QWEN38_RAGON_IMAGE.rpartition(":")[2],
    "amd-linux image": registry.QWEN38_RAGON_HIP_IMAGE.rpartition(":")[2],
    "macos tarball": MAC["tarball_sha256"],
    "macos ragon-serve": MAC["ragon_serve_sha256"],
    "spark advisor file": ADVISOR["file_sha256"],
    "spark advisor program": ADVISOR["program_sha256"],
    "windows zip": WINDOWS["proven_zip_sha256"],
    **{f"windows {name}": digest for name, digest in WINDOWS["files"].items()},
}


def test_all_packages_name_one_engine_commit():
    assert len(set(COMMITS.values())) == 1, COMMITS


def test_the_packages_are_of_the_engine_this_commit_points_at():
    # A release checks the packages by these files alone: a pointer moved without them ships the old engine.
    entry = subprocess.run(
        ["git", "ls-tree", "HEAD", "ragon-engine"],
        cwd=ROOT,
        capture_output=True,
        text=True,
        check=True,
    ).stdout.split()
    assert entry[1] == "commit"
    expected = dict.fromkeys(COMMITS, entry[2])
    assert expected == COMMITS


def test_the_mac_and_windows_packages_are_of_one_release():
    assert MAC["version"] == WINDOWS["version"]


@pytest.mark.parametrize("package", HASHES)
def test_no_package_is_a_placeholder(package):
    assert HASHES[package].strip("0"), f"{package} is not built yet: its hash is the placeholder"
