"""Rows 01-45: what stage A makes, and why the rest of those rows are still not staged."""

import json
import tomllib

import ask_conformance_stage_a as stage_a
import pytest
from ask_conformance import load_cases
from ask_conformance_seed import seed
from ask_conformance_staging import plan, stage

from dreamference.node.node_pairing import NodePairing

CASES = {case["id"]: case for case in load_cases()}
MINE = [number for number in CASES if int(number) <= 45]


@pytest.fixture
def seeded(tmp_path, monkeypatch):
    home = tmp_path / "home"
    values = seed(home) | {"$node_primary": "askconf-node-1", "$name_primary": "askconf-a"}
    monkeypatch.setenv("HOME", str(home))
    monkeypatch.setenv("USERPROFILE", str(home))
    return home, values


def test_rows_01_to_45_left_unstaged_are_exactly_these_and_say_why():
    why = {number: plan(CASES[number]) for number in MINE}
    left = {number: reason for number, reason in why.items() if reason}
    # Row 39 is staged once the half that selects a row on the page is in.
    assert {"01", "33"} <= set(left) <= {"01", "33", "39"}
    assert left["01"] == stage_a.NO_MEMBER
    assert left["33"] == stage_a.NO_MODELS_CONTROL
    if "39" in left:
        assert "selection" in left["39"]
    for number in ("02", "41", "43", "45"):
        assert why[number] is None


def test_the_models_row_is_staged_once_the_reference_has_the_control(tmp_path, monkeypatch):
    ids = json.loads(stage_a.REFERENCE_IDS.read_text(encoding="utf-8"))
    ids["controls"].append("main-model.set.modelName")
    published = tmp_path / "reference_ids.json"
    published.write_text(json.dumps(ids), encoding="utf-8")
    monkeypatch.setattr(stage_a, "REFERENCE_IDS", published)
    assert plan(CASES["33"]) is None
    assert plan(CASES["34"]) is None


@pytest.mark.parametrize("number", ["41", "43"])
def test_a_forge_off_row_turns_the_node_s_forge_off_and_the_next_row_back_on(seeded, number):
    home, values = seeded
    stage(home, CASES[number], values)
    assert stage_a.forge_enabled(home) is False
    # Read as the node reads it (ForgeSettings), in the seeded home.
    from dreamference.forge.forge_settings import ForgeSettings

    assert ForgeSettings.enabled() is False
    stage(home, CASES["45"], values)
    assert ForgeSettings.enabled() is True


def test_a_row_without_the_forge_leaves_the_config_alone(seeded):
    home, values = seeded
    stage(home, CASES["03"], values)
    assert not stage_a.forge_config(home).exists()


def test_the_switch_keeps_the_rest_of_the_config(seeded):
    home, _ = seeded
    config = stage_a.forge_config(home)
    config.parent.mkdir(parents=True, exist_ok=True)
    config.write_text('[web]\nport = 8787\n\n[forge]\nenabled = true # on\nrole = "primary"\n')
    stage_a.stage(home, CASES["41"], {})
    table = tomllib.loads(config.read_text())
    assert table == {"web": {"port": 8787}, "forge": {"enabled": False, "role": "primary"}}
    stage_a.stage(home, CASES["45"], {})
    assert tomllib.loads(config.read_text())["forge"]["enabled"] is True


def test_the_second_node_of_the_probe_row_has_no_address_so_its_read_runs_out(seeded):
    home, values = seeded
    stage(home, CASES["02"], values)
    [record] = [record for record in NodePairing.paired() if record["name"].endswith("bravo")]
    # resolve() connects only to an address found now or one given by hand (address_fixed).
    assert not record.get("address_fixed") and not record.get("address")
