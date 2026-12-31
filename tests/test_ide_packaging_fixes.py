"""Regression tests for the VS Code packaging red-team findings (fix round w2-x-ide, D5 and D14)."""

import os
import re
import shutil
import subprocess
import sys
from pathlib import Path

import pytest

ROOT = Path(__file__).resolve().parent.parent
VSCODE = ROOT / "ide" / "vscode"
LOCALES = [
    "ar",
    "bn",
    "de",
    "es",
    "fr",
    "ha",
    "hi",
    "id",
    "ja",
    "mr",
    "pcm",
    "pt",
    "ru",
    "sw",
    "te",
    "tr",
    "ur",
    "vi",
    "zh",
]
CATALOGS = {"package.nls.json", *(f"package.nls.{locale}.json" for locale in LOCALES)}
DOCS = {"README.md", "LICENSE", "CHANGELOG.md"}
# The panel, built from desktop/ui by scripts/panel.mjs and never tracked.
PANEL = {
    "media/main.css",
    "media/main.js",
    *(
        f"media/fonts/{font}.woff2"
        for font in (
            "atkinson-hyperlegible-latin-400-normal",
            "atkinson-hyperlegible-latin-700-normal",
            "inter-latin-ext-wght-normal",
            "inter-latin-wght-normal",
            "jetbrains-mono-latin-ext-wght-normal",
            "jetbrains-mono-latin-wght-normal",
        )
    ),
}
SHIPPED = (
    {
        "dist/extension.js",
        "dist/release-version.txt",
        "dist/ipc.js",
        "dist/context.js",
        "media/icon.svg",
        "media/preload.js",
        "package.json",
    }
    | PANEL
    | DOCS
    | CATALOGS
)


def test_d5_the_vsix_ignore_file_is_an_allowlist():
    text = (VSCODE / ".vscodeignore").read_text(encoding="utf-8")
    lines = [x.strip() for x in text.splitlines() if x.strip() and not x.startswith("#")]
    assert lines[0] == "**"
    assert set(lines[1:]) == {f"!{name}" for name in SHIPPED}


@pytest.mark.xfail(sys.platform == "win32", strict=True, reason="bug #6744: red on Windows")
@pytest.mark.skipif(not (VSCODE / "node_modules/.bin/vsce").exists(), reason="vsce not installed")
def test_d5_vsce_packs_only_the_shipped_files(tmp_path):
    dst = tmp_path / "vscode"
    shutil.copytree(
        VSCODE, dst, ignore=shutil.ignore_patterns("node_modules", "dist"), symlinks=True
    )
    (dst / "dist").mkdir()
    for name in ("extension.js", "release-version.txt", "ipc.js", "context.js"):
        (dst / "dist" / name).write_text("x")
    for name in PANEL:
        (dst / name).parent.mkdir(exist_ok=True)
        (dst / name).write_text("x")
    for name in DOCS | CATALOGS:
        if not (dst / name).exists():
            (dst / name).write_text("{}")
    extras = (
        "dist/extension.js.map",
        ".env",
        "signing.pem",
        ".aws/credentials",
        "coverage/lcov.info",
        "media/.extra",
        "media/other.txt",
        "media/fonts/other.woff2",
        "README.md.bak",
        "LICENSE.extra",
        "CHANGELOG.md.old",
        "package.nls.other.json",
    )
    for name in extras:
        path = dst / name
        path.parent.mkdir(parents=True, exist_ok=True)
        path.write_text("fixture")
    outside = tmp_path / "outside.txt"
    outside.write_text("fixture")
    (dst / "leak").symlink_to(outside)
    listing = subprocess.run(
        [str(VSCODE / "node_modules/.bin/vsce"), "ls", "--no-dependencies"],
        cwd=dst,
        capture_output=True,
        text=True,
        check=True,
    )
    assert set(listing.stdout.splitlines()) == SHIPPED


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
def test_d14_package_sh_refuses_versions_the_installer_and_open_vsx_refuse(bad, tmp_path):
    scripts = tmp_path / "scripts"
    scripts.mkdir()
    script = scripts / "package.sh"
    shutil.copyfile(VSCODE / "scripts/package.sh", script)
    shutil.copyfile(VSCODE / "package.json", tmp_path / "package.json")
    archive = tmp_path / "existing.vsix"
    archive.touch()
    dist = tmp_path / "dist"
    dist.mkdir()
    # If version validation regresses, the fixture has tools and artifacts just like a build.
    tools = tmp_path / "node_modules/.bin"
    tools.mkdir(parents=True)
    for name in ("tsc", "esbuild", "vsce", "npx"):
        (tools / name).write_text("#!/bin/sh\nexit 19\n")
        (tools / name).chmod(0o700)
    done = subprocess.run(
        ["bash", str(script)],
        env={**os.environ, "PATH": f"{tools}:{os.environ['PATH']}", "RAGON_VERSION": bad},
        cwd=tmp_path,
        capture_output=True,
        text=True,
        encoding="utf-8",
        check=False,
    )
    assert archive.is_file() and dist.is_dir()
    assert done.returncode != 0 and "not a release version" in done.stderr, (
        bad,
        done.stderr[-200:],
    )


def test_d14_the_version_rule_is_the_installers():
    """package.sh and ide_install.rs's is_valid_release_version agree on the prerelease tail."""
    script = (VSCODE / "scripts" / "package.sh").read_text(encoding="utf-8")
    assert "(-[0-9A-Za-z]+(\\.[0-9A-Za-z]+)*)?$" in script
    assert not re.search(r"\(-\[0-9A-Za-z\.\]\+\)", script)
    rust = (ROOT / "ragon-rs" / "src" / "ide_install.rs").read_text(encoding="utf-8")
    assert "b.is_ascii_alphanumeric() || b == b'.'" in rust


def test_the_bundle_resolves_smol_toml_from_the_extension_install():
    # src/node.ts pulls in desktop/electron/src/ask.ts, which imports smol-toml; esbuild resolves
    # from the importing file, and desktop/electron has no node_modules in a clean checkout.
    import json

    build = json.loads((VSCODE / "package.json").read_text(encoding="utf-8"))["scripts"]["build"]
    assert "--alias:smol-toml=./node_modules/smol-toml" in build


@pytest.mark.skipif(
    not (VSCODE / "node_modules" / "esbuild").is_dir()
    or not (ROOT / "desktop" / "ui" / "node_modules" / "vite").is_dir()
    or (ROOT / "desktop" / "electron" / "node_modules").exists()
    or not shutil.which("npm"),
    reason="needs ide/vscode and desktop/ui installed, desktop/electron NOT installed (a clean checkout)",
)
def test_npm_run_build_works_in_a_clean_checkout():
    r = subprocess.run(
        ["npm", "run", "build"], cwd=VSCODE, capture_output=True, text=True, timeout=300
    )
    assert r.returncode == 0, r.stdout[-800:] + r.stderr[-800:]
    assert (VSCODE / "dist" / "extension.js").is_file()
