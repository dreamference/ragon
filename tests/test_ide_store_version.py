"""The editor extension's store version is checked on every pull request and explained (tracker #1851).

The packed-archive test of the store number skips without a release version, which a pull request
and a push do not name, so their package step names the manifest's.
"""

import json
import os
import subprocess
import sys
from pathlib import Path

import pytest
import yaml

ROOT = Path(__file__).resolve().parent.parent
MANIFEST = json.loads((ROOT / "ide" / "vscode" / "package.json").read_text(encoding="utf-8"))


def _package_step() -> dict:
    workflow = (ROOT / ".github" / "workflows" / "ide-extension.yml").read_text(encoding="utf-8")
    steps = yaml.safe_load(workflow)["jobs"]["vsix"]["steps"]
    return next(step for step in steps if step.get("name") == "Package and gate")


@pytest.mark.skipif(sys.platform == "win32", reason="the step is bash on a Linux runner")
@pytest.mark.parametrize(("named", "packaged"), [("", MANIFEST["version"]), ("1.2.3", "1.2.3")])
def test_the_package_step_always_packages_a_release_version(tmp_path, named, packaged):
    for name, body in {
        "npm": 'echo "$RAGON_VERSION" > "$SEEN"',
        "node": f"echo {MANIFEST['version']}",
    }.items():
        stub = tmp_path / name
        stub.write_text(f"#!/bin/sh\n{body}\n", encoding="utf-8")
        stub.chmod(0o755)
    seen = tmp_path / "seen"
    env = {"PATH": f"{tmp_path}{os.pathsep}{os.environ['PATH']}", "SEEN": str(seen)}
    step = _package_step()
    subprocess.run(
        ["bash", "-eo", "pipefail", "-c", step["run"]],
        cwd=ROOT / "ide" / "vscode",
        env={**env, "RAGON_VERSION": named},
        check=True,
    )
    assert seen.read_text(encoding="utf-8").strip() == packaged


def test_the_guide_says_how_the_store_number_maps_to_the_release():
    guide = (ROOT / "docs" / "ide.md").read_text(encoding="utf-8")
    assert "0.9.13000" in guide and "X.Y.Z.P" in guide
