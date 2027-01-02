"""The stand-in release switch (Windows answers Q38) exists in test builds only.

`ragon update` trusts a stand-in release's test keys only in a launcher built with the
`standin-release` feature. Nothing that builds a release may turn it on: not a release workflow, not
the branded build, not the launcher hook patch, and not a default feature. One workflow runs the
tests that need it, through `runs/7227.sh`; it packages and uploads nothing (bug #7227).
"""

import re
import tomllib
from pathlib import Path

import pytest
import yaml

ROOT = Path(__file__).resolve().parent.parent
FEATURE = "standin-release"
TEST_ONLY = "client-update-tests.yml"


def test_the_feature_exists_and_is_not_a_default():
    manifest = tomllib.loads((ROOT / "ragon-rs" / "Cargo.toml").read_text(encoding="utf-8"))
    features = manifest["features"]
    assert features[FEATURE] == []
    assert FEATURE not in features.get("default", [])


def enables(path: Path, seen: set[Path]) -> bool:
    """Whether the file, or a run script it names (and so on), names the feature."""
    if path in seen or not path.is_file():
        return False
    seen.add(path)
    text = path.read_text(encoding="utf-8")
    named = re.findall(r"\bruns/([\w.-]+\.(?:sh|ps1|bash))\b", text)
    return FEATURE in text or any(enables(ROOT / "runs" / name, seen) for name in named)


@pytest.mark.xfail(strict=True, reason="bug #7227: the release build runs runs/7227.sh")
def test_only_the_test_workflow_enables_the_stand_in_switch():
    workflows = sorted((ROOT / ".github").rglob("*.y*ml"))
    assert [path.name for path in workflows if enables(path, set())] == [TEST_ONLY]


@pytest.mark.xfail(strict=True, reason="bug #7227: the test-only workflow does not exist yet")
def test_the_test_workflow_ships_nothing_and_no_workflow_can_call_it():
    path = ROOT / ".github" / "workflows" / TEST_ONLY
    text = path.read_text(encoding="utf-8")
    workflow = yaml.safe_load(text)
    assert set(workflow[True]) == {"push", "workflow_dispatch"}
    assert workflow["permissions"] == {"contents": "read"}
    [job] = workflow["jobs"].values()
    assert "permissions" not in job
    # Only these two actions: no upload, and no cache a release build could restore.
    used = {step["uses"].partition("@")[0] for step in job["steps"] if "uses" in step}
    assert used == {"actions/checkout", "actions/setup-python"}
    assert "secrets." not in text
    # The run script then makes its own export and target directory.
    assert "RUN_EXPORT" not in text
    assert "CARGO_TARGET_DIR" not in text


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
