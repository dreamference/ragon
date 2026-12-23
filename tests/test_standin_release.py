"""The stand-in release switch (Windows answers Q38) exists in test builds only.

`ragon update` trusts a stand-in release's test keys only in a launcher built with the
`standin-release` feature. Nothing that builds a release may turn it on: not a workflow, not the
branded build, not the launcher hook patch, and not a default feature.
"""

import re
import tomllib
from pathlib import Path

ROOT = Path(__file__).resolve().parent.parent
FEATURE = "standin-release"


def test_the_feature_exists_and_is_not_a_default():
    manifest = tomllib.loads((ROOT / "ragon-rs" / "Cargo.toml").read_text(encoding="utf-8"))
    features = manifest["features"]
    assert features[FEATURE] == []
    assert FEATURE not in features.get("default", [])


def test_no_workflow_enables_the_stand_in_switch():
    workflows = sorted((ROOT / ".github").rglob("*.y*ml"))
    assert workflows
    for path in workflows:
        assert FEATURE not in path.read_text(encoding="utf-8"), path


def test_the_launcher_hook_takes_the_crate_without_features():
    patch = (ROOT / "codex-patches" / "0002-ragon-launcher-hook.patch").read_text(encoding="utf-8")
    lines = [line for line in patch.splitlines() if re.match(r"\+ragon-launcher\s*=", line)]
    assert lines == ['+ragon-launcher = { path = "../ragon" }']


def test_no_build_script_names_the_feature():
    for directory in ("scripts", "codex-patches", "packaging"):
        base = ROOT / directory
        if not base.is_dir():
            continue
        for path in base.rglob("*"):
            if path.is_file() and path.suffix in {".py", ".sh", ".ps1", ".patch", ".toml", ".yml"}:
                assert FEATURE not in path.read_text(errors="replace", encoding="utf-8"), path
