"""Tests for the Labs registry: the switches, the English strings and the read/write helpers."""

import pytest

from dreamference.config.labs_registry import (
    DIFFUSION_SIDECAR,
    ENGLISH,
    SIGNAL_PAIRING_PASSWORD,
    SWITCHES,
    TABLE,
    LabsRegistry,
)
from dreamference.config.labs_switch import LabsSwitch


def test_registry_constants():
    assert TABLE == "labs"
    assert DIFFUSION_SIDECAR == "diffusion_sidecar"
    assert SIGNAL_PAIRING_PASSWORD in {switch.name for switch in SWITCHES}
    switch = SWITCHES[0]
    assert isinstance(switch, LabsSwitch)
    assert switch.name == DIFFUSION_SIDECAR
    assert "diffusion" in switch.effect
    assert "ragon-admin server start" in switch.rollback
    assert set(ENGLISH) == {"unknownSwitch", "notBool", "on", "off"}


def test_enabled_missing_file(tmp_path):
    path = tmp_path / "config.toml"
    assert LabsRegistry.enabled(DIFFUSION_SIDECAR, path) is False
    assert LabsRegistry.enabled("nope", path) is False


def test_enabled_from_file(tmp_path):
    path = tmp_path / "config.toml"
    LabsRegistry.set_switch(DIFFUSION_SIDECAR, True, path)
    assert LabsRegistry.enabled(DIFFUSION_SIDECAR, path) is True
    assert LabsRegistry.enabled("nope", path) is False


def test_enabled_bad_table(tmp_path):
    path = tmp_path / "config.json"
    path.write_text('{"labs": "yes"}', encoding="utf-8")
    assert LabsRegistry.enabled(DIFFUSION_SIDECAR, path) is False


def test_enabled_bad_file(tmp_path):
    path = tmp_path / "config.json"
    path.write_text("not json", encoding="utf-8")
    assert LabsRegistry.enabled(DIFFUSION_SIDECAR, path) is False


def test_list_switches(tmp_path):
    path = tmp_path / "config.toml"
    out = LabsRegistry.list_switches(path)
    sw = next(item for item in out["switches"] if item["name"] == DIFFUSION_SIDECAR)
    assert sw == {
        "name": DIFFUSION_SIDECAR,
        "on": False,
        "effect": SWITCHES[0].effect,
        "rollback": SWITCHES[0].rollback,
    }


def test_set_switch_unknown_or_non_bool(tmp_path):
    path = tmp_path / "config.toml"
    with pytest.raises(ValueError, match=ENGLISH["unknownSwitch"]):
        LabsRegistry.set_switch("nope", True, path)
    with pytest.raises(ValueError, match=ENGLISH["notBool"]):
        LabsRegistry.set_switch(DIFFUSION_SIDECAR, 1, path)
    assert not path.exists()


def test_set_switch_on_off_round_trip(tmp_path):
    path = tmp_path / "config.toml"
    assert LabsRegistry.set_switch(DIFFUSION_SIDECAR, True, path) == ENGLISH["on"]
    switches = {item["name"]: item["on"] for item in LabsRegistry.list_switches(path)["switches"]}
    assert switches[DIFFUSION_SIDECAR] is True
    assert LabsRegistry.set_switch(DIFFUSION_SIDECAR, False, path) == ENGLISH["off"]
    switches = {item["name"]: item["on"] for item in LabsRegistry.list_switches(path)["switches"]}
    assert switches[DIFFUSION_SIDECAR] is False


def test_set_switch_keeps_other_tables(tmp_path):
    path = tmp_path / "config.toml"
    path.write_text("[night]\nbest_of = 3\n", encoding="utf-8")
    LabsRegistry.set_switch(DIFFUSION_SIDECAR, True, path)
    text = path.read_text(encoding="utf-8")
    assert "best_of" in text and "true" in text.lower()
