"""The VS Code extension bundle resolves its shared ask module's smol-toml import in a clean checkout."""

import json
import shutil
import subprocess
from pathlib import Path

import pytest

ROOT = Path(__file__).resolve().parent.parent
VSCODE = ROOT / "ide" / "vscode"


def test_the_bundle_resolves_smol_toml_from_the_extension_install():
    # extension.ts pulls in desktop/electron/src/ask.ts, which imports smol-toml; esbuild resolves
    # from the importing file, and desktop/electron has no node_modules in a clean checkout.
    build = json.loads((VSCODE / "package.json").read_text())["scripts"]["build"]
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
