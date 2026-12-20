"""Rows 33, 62 and 90: each counts as staged with its fixture and as not staged without it."""

import runpy
import subprocess
import sys
from pathlib import Path

import ask_conformance_stage_a as stage_a
import ask_conformance_stage_b as stage_b
import ask_conformance_staging as staging
import pytest
from ask_conformance import load_cases
from ask_conformance_seed import seed

from dreamference.chat.desktop_runner import DesktopRunner
from dreamference.runner.codex_branded_builder import CodexBrandedBuilder

ROOT = Path(__file__).resolve().parent.parent
RUN = runpy.run_path(str(ROOT / "scripts" / "ask_conformance_run.py"))
ADMIN = runpy.run_path(str(ROOT / "scripts" / "ask_conformance_admin.py"))
CASES = {case["id"]: case for case in load_cases()}


@pytest.fixture
def seeded(tmp_path, monkeypatch):
    home = tmp_path / "home"
    values = seed(home) | {"$node_primary": "askconf-node-1", "$name_primary": "askconf-a"}
    monkeypatch.setenv("HOME", str(home))
    monkeypatch.setenv("USERPROFILE", str(home))
    # `hide_source` replaces `has_source` on the real classes for good; setting each one here first
    # makes monkeypatch put the original back, so no later test sees a node without source.
    from dreamference.chat.desktop_runner import DesktopRunner
    from dreamference.runner.codex_branded_builder import CodexBrandedBuilder

    for owner in (CodexBrandedBuilder, DesktopRunner):
        monkeypatch.setattr(owner, "has_source", owner.__dict__["has_source"])
    return home, values


def test_row_33_is_staged_with_the_models_control_and_not_without(tmp_path, monkeypatch):
    # The Models area registers the main-model form: the row stages (nothing to stage) and runs.
    assert staging.plan(CASES["33"]) is None
    assert RUN["blocked"](CASES["33"], "off") is None
    import json

    ids = json.loads(stage_a.REFERENCE_IDS.read_text(encoding="utf-8"))
    ids["controls"] = [item for item in ids["controls"] if not item.startswith(stage_a.MODELS_CONTROL)]
    published = tmp_path / "reference_ids.json"
    published.write_text(json.dumps(ids), encoding="utf-8")
    monkeypatch.setattr(stage_a, "REFERENCE_IDS", published)
    # Without the control the row is a product gap again, not staged.
    assert staging.plan(CASES["33"]) == stage_a.NO_MODELS_CONTROL
    assert RUN["blocked"](CASES["33"], "off") == f"setup not staged: {stage_a.NO_MODELS_CONTROL}"


def test_row_62_runs_without_a_source_checkout_and_the_other_rows_with_one(seeded, monkeypatch):
    home, values = seeded
    # hide_source assigns the two classes' has_source for good; hand the originals back after.
    for owner in (CodexBrandedBuilder, DesktopRunner):
        monkeypatch.setattr(owner, "has_source", owner.__dict__["has_source"])
    marker = home / stage_b.SOURCE_MARKER
    assert RUN["blocked"](CASES["62"], "off") is None
    staging.stage(home, CASES["62"], values)
    assert marker.is_file()
    # The rig's ragon-admin hides the source while the marker is there ...
    assert ADMIN["hide_source"](home) is True
    # ... and the next row (a real checkout) takes the marker away again.
    staging.stage(home, CASES["61"], values)
    assert not marker.exists()
    assert ADMIN["hide_source"](home) is False


def test_row_62_is_not_staged_without_the_marker_part(seeded, monkeypatch):
    home, values = seeded
    monkeypatch.setattr(stage_b, "SOURCE_ABSENT", "unmade_tag")
    staging.stage(home, CASES["62"], values)
    assert not (home / stage_b.SOURCE_MARKER).exists()


def test_row_90_needs_a_second_admin_to_ask_first(seeded):
    home, values = seeded
    case = CASES["90"]
    assert RUN["blocked"](case, "off", True) is None
    assert "another admin" in RUN["blocked"](case, "off", False)
    # The canary sits in the backup status, and the other admin's words are seeded.
    assert not RUN["unstaged"](case, values, "off", True)
    staging.stage(home, case, values)
    assert values["$other_user_words"] in str(values) and values["$status_secret"]


def test_hiding_the_source_does_not_outlive_the_row_62_test():
    """The builder tests that follow the row 62 test still see the real `has_source`."""
    tests = Path(__file__).resolve().parent
    ordered = [
        f"{tests / 'test_ask_conformance_fixture_rows.py'}::"
        "test_row_62_runs_without_a_source_checkout_and_the_other_rows_with_one",
        f"{tests / 'test_codex_branded_builder.py'}::"
        "test_a_checkout_needs_both_the_patch_series_and_the_launcher_crate",
    ]
    done = subprocess.run(
        [sys.executable, "-m", "pytest", "-q", "-p", "no:xdist", "-p", "no:randomly", *ordered],
        cwd=ROOT,
        capture_output=True,
        text=True,
        check=False,
    )
    assert done.returncode == 0, done.stdout[-1500:]
