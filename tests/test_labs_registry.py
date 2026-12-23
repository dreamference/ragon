"""Tests for the Labs registry: the switches, the English strings and the read/write helpers."""

import pytest

from dreamference.accounts.accounts_service import AccountsService
from dreamference.config.labs_registry import (
    DIFFUSION_SIDECAR,
    ENGLISH,
    SHARED_THROTTLE,
    SWITCHES,
    TABLE,
    LabsRegistry,
)
from dreamference.config.labs_switch import LabsSwitch


def test_registry_constants():
    assert TABLE == "labs"
    assert DIFFUSION_SIDECAR == "diffusion_sidecar"
    assert {switch.name for switch in SWITCHES} == {DIFFUSION_SIDECAR, SHARED_THROTTLE}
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
    sw = next(s for s in out["switches"] if s["name"] == DIFFUSION_SIDECAR)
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
    sw = next(
        s for s in LabsRegistry.list_switches(path)["switches"] if s["name"] == DIFFUSION_SIDECAR
    )
    assert sw["on"] is True
    assert LabsRegistry.set_switch(DIFFUSION_SIDECAR, False, path) == ENGLISH["off"]
    sw = next(
        s for s in LabsRegistry.list_switches(path)["switches"] if s["name"] == DIFFUSION_SIDECAR
    )
    assert sw["on"] is False


def test_set_switch_keeps_other_tables(tmp_path):
    path = tmp_path / "config.toml"
    path.write_text("[night]\nbest_of = 3\n", encoding="utf-8")
    LabsRegistry.set_switch(DIFFUSION_SIDECAR, True, path)
    text = path.read_text(encoding="utf-8")
    assert "best_of" in text and "true" in text.lower()


def test_shared_throttle_uses_the_accounts_switch(tmp_path):
    path = tmp_path / "config.toml"
    path.write_text("[accounts]\nother = true\n[labs]\nshared_throttle = false\n")

    def listed():
        switches = LabsRegistry.list_switches(path)["switches"]
        return next(s["on"] for s in switches if s["name"] == SHARED_THROTTLE)

    assert listed() is True, "on by default; only the accounts table has the switch"
    assert LabsRegistry.enabled(SHARED_THROTTLE, path) is True
    assert AccountsService.shared_throttle_enabled(path) is True
    for on in (False, True):
        LabsRegistry.set_switch(SHARED_THROTTLE, on, path)
        assert listed() is on
        assert AccountsService.shared_throttle_enabled(path) is on
        assert "other = true" in path.read_text()


@pytest.mark.parametrize("text", ["[accounts\n", "[accounts]\nshared_throttle = false\n["])
def test_a_broken_file_reads_as_the_services_do_and_is_not_listed_or_overwritten(tmp_path, text):
    path = tmp_path / "config.toml"
    path.write_text(text, encoding="utf-8")
    assert LabsRegistry.enabled(DIFFUSION_SIDECAR, path) is False
    assert LabsRegistry.enabled(SHARED_THROTTLE, path) is True
    assert AccountsService.shared_throttle_enabled(path) is True
    with pytest.raises(ValueError):
        LabsRegistry.list_switches(path)
    with pytest.raises(ValueError):
        LabsRegistry.set_switch(SHARED_THROTTLE, False, path)
    assert path.read_text(encoding="utf-8") == text
