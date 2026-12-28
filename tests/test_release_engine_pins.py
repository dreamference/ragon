"""The four node packages of a release carry one engine: both Linux images, the Windows zip and the Mac tarball."""

import json
from pathlib import Path

import pytest

from dreamference.hardware import model_matrix_registry as registry

ROOT = Path(__file__).resolve().parents[1]
MAC = json.loads((ROOT / ".github/release-engine-macos.json").read_text(encoding="utf-8"))
WINDOWS = json.loads((ROOT / ".github/release-engine-windows.json").read_text(encoding="utf-8"))
COMMITS = {
    "spark": registry.QWEN38_RAGON_ENGINE_COMMIT,
    "amd-linux": registry.QWEN38_RAGON_HIP_ENGINE_COMMIT,
    "macos": MAC["engine_commit"],
    "windows": WINDOWS["engine_commit"],
}
# Every hash a release checks a package by. All zeros stands for a package that is not built yet.
HASHES = {
    "spark image": registry.QWEN38_RAGON_IMAGE.rpartition(":")[2],
    "amd-linux image": registry.QWEN38_RAGON_HIP_IMAGE.rpartition(":")[2],
    "macos tarball": MAC["tarball_sha256"],
    "macos ragon-serve": MAC["ragon_serve_sha256"],
    "macos advisor stage": MAC["ragon_mac_stage_sha256"],
    "windows zip": WINDOWS["proven_zip_sha256"],
    **{f"windows {name}": digest for name, digest in WINDOWS["files"].items()},
}


def test_all_four_packages_name_one_engine_commit():
    assert len(set(COMMITS.values())) == 1, COMMITS


def test_the_mac_and_windows_packages_are_of_one_release():
    assert MAC["version"] == WINDOWS["version"]


@pytest.mark.parametrize("package", HASHES)
def test_no_package_is_a_placeholder(package):
    assert HASHES[package].strip("0"), f"{package} is not built yet: its hash is the placeholder"
