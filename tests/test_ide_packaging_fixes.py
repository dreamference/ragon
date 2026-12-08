"""Regression tests for the VS Code packaging red-team findings (fix round w2-x-ide, D5 and D14)."""

import os
import re
import shutil
import subprocess
from pathlib import Path

import pytest

ROOT = Path(__file__).resolve().parent.parent
VSCODE = ROOT / "ide" / "vscode"
SHIPPED = {
    "!dist/extension.js",
    "!media/**",
    "!package.json",
    "!README*",
    "!LICENSE*",
    "!CHANGELOG*",
}


def test_d5_the_vsix_ignore_file_is_an_allowlist():
    text = (VSCODE / ".vscodeignore").read_text()
    lines = [x.strip() for x in text.splitlines() if x.strip() and not x.startswith("#")]
    assert lines[0] == "**"
    assert set(lines[1:]) <= SHIPPED
    assert "!dist/extension.js" in lines


@pytest.mark.skipif(not (VSCODE / "node_modules/.bin/vsce").exists(), reason="vsce not installed")
def test_d5_vsce_packs_no_stray_secret_or_symlink(tmp_path):
    dst = tmp_path / "vscode"
    shutil.copytree(
        VSCODE, dst, ignore=shutil.ignore_patterns("node_modules", "dist"), symlinks=True
    )
    (dst / "node_modules").symlink_to(VSCODE / "node_modules")
    (dst / "dist").mkdir()
    (dst / "dist" / "extension.js").write_text("x")
    (dst / "dist" / "extension.js.map").write_text("m")
    (dst / ".env").write_text("K=1")
    (dst / "signing.pem").write_text("k")
    (dst / ".aws").mkdir()
    (dst / ".aws" / "credentials").write_text("k")
    (dst / "coverage").mkdir()
    (dst / "coverage" / "lcov.info").write_text("c")
    (dst / "leak").symlink_to("/etc/passwd")
    listing = subprocess.run(
        [str(VSCODE / "node_modules/.bin/vsce"), "ls", "--no-dependencies"],
        cwd=dst,
        capture_output=True,
        text=True,
        check=False,
    ).stdout.split()
    assert "dist/extension.js" in listing and "package.json" in listing
    leaked = [
        f
        for f in listing
        if f.startswith((".env", ".aws", "coverage", "leak", "src")) or f.endswith((".pem", ".map"))
    ]
    assert not leaked, leaked


def package_sh(version: str) -> subprocess.CompletedProcess[str]:
    return subprocess.run(
        ["bash", str(VSCODE / "scripts" / "package.sh")],
        env={**os.environ, "RAGON_VERSION": version},
        cwd=VSCODE,
        capture_output=True,
        text=True,
        check=False,
    )


@pytest.mark.parametrize(
    "bad",
    [
        "1.2.3-..",
        "1.2.3-.",
        "1.2.3-a..b",
        "1.2.3-.a",
        "1.2.3-a.",
        "1.2.3-a-b",
        "1.2.3-",
        "1.2",
        "../1.2.3",
        "1.2.3 x",
    ],
)
def test_d14_package_sh_refuses_versions_the_installer_and_open_vsx_refuse(bad):
    done = package_sh(bad)
    assert done.returncode != 0 and "not a release version" in done.stderr, (
        bad,
        done.stderr[-200:],
    )


def test_d14_the_version_rule_is_the_installers():
    """package.sh and ide_install.rs's is_valid_release_version agree on the prerelease tail."""
    script = (VSCODE / "scripts" / "package.sh").read_text()
    assert "(-[0-9A-Za-z]+(\\.[0-9A-Za-z]+)*)?$" in script
    assert not re.search(r"\(-\[0-9A-Za-z\.\]\+\)", script)
    rust = (ROOT / "ragon-rs" / "src" / "ide_install.rs").read_text()
    assert "b.is_ascii_alphanumeric() || b == b'.'" in rust
