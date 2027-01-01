"""The Windows files the release's asset check demands, the node's sidecar archive among them.

`install.ps1 -Role node` and `ragon update` fetch `ragon-sidecars-<version>-windows-x86_64.zip` when
a release carries it and set the node up without sidecars when it does not, so a release that builds
Windows is refused without it (windows-sidecars.yml builds it, bug #1467). This runs the release
workflow's own "Check the assets" step (its bash, extracted from release.yml) with the real
`scripts/release_asset_check.py` over a folder of artifacts.
"""

import hashlib
import os
import re
import subprocess
from pathlib import Path

import yaml

ROOT = Path(__file__).resolve().parent.parent
VERSION = "0.9.11"
SIDECARS = f"ragon-sidecars-{VERSION}-windows-x86_64.zip"
ENGINE = f"ragon-engine-{VERSION}-windows-gfx1151.zip"
MAC_ENGINE = f"ragon-engine-macos-arm64-{VERSION}.tar.gz"
RESCUE = "ragon-rescue-x86_64-pc-windows-msvc.gz"
EXPORTER = "ragon-telemetry-export-x86_64-pc-windows-msvc.gz"


def _check_script() -> str:
    workflow = yaml.safe_load((ROOT / ".github/workflows/release.yml").read_text())
    for job in workflow["jobs"].values():
        for step in job.get("steps", []):
            if step.get("name") == "Check the assets against the previous release":
                # GitHub fills `${{ inputs.x }}` before bash sees it: here every one is false.
                return re.sub(r"\$\{\{[^}]*\}\}", "false", step["run"])
    raise AssertionError("the release has no asset check step")


def _run_step(
    tmp_path: Path,
    names: list[str],
    prerelease: str,
    windows: str = "true",
    previous: tuple[str, ...] = (),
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
    for more in (".sig", ".digest", ".digest.sig"):
        (tmp_path / f"SHA256SUMS{more}").write_bytes(b"sig")
    bin_dir = tmp_path / "bin"
    bin_dir.mkdir()
    gh = (
        bin_dir / "gh"
    )  # the only stand-in: no network, a previous release with the assets the test names
    gh.write_text(
        '#!/bin/sh\ncase "$2" in list|--paginate) echo v0.9.10;; view) printf "%s" "$PREVIOUS";; esac\nexit 0\n'
    )
    gh.chmod(0o755)
    env = {
        **os.environ,
        "PATH": f"{bin_dir}:{os.environ['PATH']}",
        "VERSION": VERSION,
        "PREVIOUS": "".join(f"{name}\n" for name in previous),
        "GITHUB_REPOSITORY": "x/y",
        "SKIP_RELEASE_NOTES": "false",
        "PRERELEASE": prerelease,
        "BUILD_WINDOWS": windows,
    }
    return subprocess.run(
        ["bash", "-e", "-c", _check_script()], cwd=tmp_path, env=env, capture_output=True, text=True
    )


def test_a_release_without_a_file_the_windows_node_needs_is_refused(tmp_path):
    done = _run_step(tmp_path, [ENGINE, MAC_ENGINE, SIDECARS, EXPORTER], prerelease="false")
    assert done.returncode != 0, done.stdout
    assert f"Missing against v0.9.10: {RESCUE}." in done.stdout


def test_a_release_without_the_sidecar_archive_is_refused(tmp_path):
    """Bug #1467: such a release gave Windows nodes no web search, voice, image search or forge."""
    done = _run_step(tmp_path, [ENGINE, MAC_ENGINE, RESCUE, EXPORTER], prerelease="false")
    assert done.returncode != 0, done.stdout
    assert f"Missing against v0.9.10: {SIDECARS}." in done.stdout


def test_a_release_carrying_the_archive_passes_the_check(tmp_path):
    done = _run_step(tmp_path, [ENGINE, MAC_ENGINE, SIDECARS, RESCUE, EXPORTER], prerelease="false")
    assert done.returncode == 0, done.stdout + done.stderr
    assert "::warning::" not in done.stdout


def test_a_build_without_windows_does_not_expect_it(tmp_path):
    done = _run_step(tmp_path, [MAC_ENGINE], prerelease="true", windows="false")
    assert SIDECARS not in done.stdout


def test_a_release_without_the_telemetry_exporter_is_refused(tmp_path):
    """Bug #2528: the Windows exporter is a file the asset check demands from 0.9.12 on."""
    done = _run_step(tmp_path, [ENGINE, MAC_ENGINE, SIDECARS, RESCUE], prerelease="false")
    assert done.returncode != 0, done.stdout
    assert f"Missing against v0.9.10: {EXPORTER}." in done.stdout
