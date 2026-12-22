"""Tests for the Labs registry: the switches, the English strings and the read/write helpers."""

import pytest

from dreamference.config.labs_registry import (
    AUTHENTICATE_PRIMARY_PAGE,
    DIFFUSION_SIDECAR,
    ENGLISH,
    SWITCHES,
    TABLE,
    LabsRegistry,
)
from dreamference.config.labs_switch import LabsSwitch


def test_registry_constants():
    assert TABLE == "labs"
    assert DIFFUSION_SIDECAR == "diffusion_sidecar"
    assert AUTHENTICATE_PRIMARY_PAGE == "authenticate_primary_page"
    switches = {switch.name: switch for switch in SWITCHES}
    assert set(switches) == {AUTHENTICATE_PRIMARY_PAGE, DIFFUSION_SIDECAR}
    switch = switches[DIFFUSION_SIDECAR]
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
    assert {switch["name"]: switch for switch in out["switches"]} == {
        switch.name: {
            "name": switch.name,
            "on": False,
            "effect": switch.effect,
            "rollback": switch.rollback,
        }
        for switch in SWITCHES
    }


def test_set_switch_unknown_or_non_bool(tmp_path):
    path = tmp_path / "config.toml"
    with pytest.raises(ValueError, match=ENGLISH["unknownSwitch"]):
        LabsRegistry.set_switch("nope", True, path)
    with pytest.raises(ValueError, match=ENGLISH["notBool"]):
        LabsRegistry.set_switch(DIFFUSION_SIDECAR, 1, path)
    assert not path.exists()


@pytest.mark.parametrize("name", [DIFFUSION_SIDECAR, AUTHENTICATE_PRIMARY_PAGE])
def test_set_switch_on_off_round_trip(tmp_path, name):
    path = tmp_path / "config.toml"
    assert LabsRegistry.enabled(name, path) is False
    assert LabsRegistry.set_switch(name, True, path) == ENGLISH["on"]
    states = {
        switch["name"]: switch["on"] for switch in LabsRegistry.list_switches(path)["switches"]
    }
    assert states[name] is True
    assert LabsRegistry.set_switch(name, False, path) == ENGLISH["off"]
    states = {
        switch["name"]: switch["on"] for switch in LabsRegistry.list_switches(path)["switches"]
    }
    assert states[name] is False


def test_set_switch_keeps_other_tables(tmp_path):
    path = tmp_path / "config.toml"
    path.write_text("[night]\nbest_of = 3\n", encoding="utf-8")
    LabsRegistry.set_switch(DIFFUSION_SIDECAR, True, path)
    text = path.read_text(encoding="utf-8")
    assert "best_of" in text and "true" in text.lower()
