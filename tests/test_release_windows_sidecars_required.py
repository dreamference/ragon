"""Row 3 of the fake-tests audit: a release without the Windows node's sidecar archive is refused.

`install.ps1 -Role node` and `ragon update` fetch `ragon-sidecars-<version>-windows-x86_64.zip`; a
release that never builds it installs every Windows node without sidecars. This runs the release
workflow's own "Check the assets" step (its bash, extracted from release.yml) with the real
`scripts/release_asset_check.py` over a folder of artifacts, once without the archive and once with it.
"""

import hashlib
import os
import re
import subprocess
from pathlib import Path

import pytest
import yaml

ROOT = Path(__file__).resolve().parent.parent
VERSION = "0.9.11"
SIDECARS = f"ragon-sidecars-{VERSION}-windows-x86_64.zip"
ENGINE = f"ragon-engine-{VERSION}-windows-gfx1151.zip"
MAC_ENGINE = f"ragon-engine-macos-arm64-{VERSION}.tar.gz"
RESCUE = "ragon-rescue-x86_64-pc-windows-msvc.gz"
WSL = ["ragon-wsl-amd64.tar.gz", "ragon-wsl-arm64.tar.gz"]


def _check_script() -> str:
    workflow = yaml.safe_load((ROOT / ".github/workflows/release.yml").read_text())
    for job in workflow["jobs"].values():
        for step in job.get("steps", []):
            if step.get("name") == "Check the assets against the previous release":
                # GitHub fills `${{ inputs.x }}` before bash sees it: here every one is false.
                return re.sub(r"\$\{\{[^}]*\}\}", "false", step["run"])
    raise AssertionError("the release has no asset check step")


def _run_step(
    tmp_path: Path, names: list[str], prerelease: str, windows: str = "true"
) -> subprocess.CompletedProcess:
    (tmp_path / "source").mkdir()
    (tmp_path / "source" / "scripts").symlink_to(ROOT / "scripts")
    artifacts = tmp_path / "artifacts"
    artifacts.mkdir()
    for name in names:
        (artifacts / name).write_bytes(b"x")
    sums = "".join(
        f"{hashlib.sha256(f.read_bytes()).hexdigest()}  {f.name}\n"
        for f in sorted(artifacts.iterdir())
    )
    (tmp_path / "SHA256SUMS").write_text(sums)
    (tmp_path / "SHA256SUMS.sig").write_bytes(b"sig")
    bin_dir = tmp_path / "bin"
    bin_dir.mkdir()
    gh = (
        bin_dir / "gh"
    )  # the only stand-in: no network, a previous release with no assets to compare
    gh.write_text(
        '#!/bin/sh\ncase "$2" in list) echo v0.9.10;; esac\n[ "$2" = view ] && : \nexit 0\n'
    )
    gh.chmod(0o755)
    env = {
        **os.environ,
        "PATH": f"{bin_dir}:{os.environ['PATH']}",
        "VERSION": VERSION,
        "GITHUB_REPOSITORY": "x/y",
        "SKIP_RELEASE_NOTES": "false",
        "PRERELEASE": prerelease,
        "BUILD_WINDOWS": windows,
    }
    return subprocess.run(
        ["bash", "-e", "-c", _check_script()], cwd=tmp_path, env=env, capture_output=True, text=True
    )


@pytest.mark.parametrize("missing", [SIDECARS, RESCUE])
def test_a_release_without_a_file_the_windows_node_needs_is_refused(tmp_path, missing):
    names = [name for name in (ENGINE, MAC_ENGINE, SIDECARS, RESCUE, *WSL) if name != missing]
    done = _run_step(tmp_path, names, prerelease="false")
    assert done.returncode != 0, done.stdout
    assert f"Missing against v0.9.10: {missing}." in done.stdout


def test_a_release_carrying_the_archive_passes_the_check(tmp_path):
    done = _run_step(tmp_path, [ENGINE, MAC_ENGINE, SIDECARS, RESCUE, *WSL], prerelease="false")
    assert done.returncode == 0, done.stdout + done.stderr


def test_a_build_without_windows_does_not_expect_it(tmp_path):
    done = _run_step(tmp_path, [MAC_ENGINE, *WSL], prerelease="true", windows="false")
    assert SIDECARS not in done.stdout
