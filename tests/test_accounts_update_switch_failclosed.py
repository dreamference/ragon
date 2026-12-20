"""RS-5: `UpdateSwitch` fails closed on damaged or foreign state and recovers on the next write."""

import json
import os

import pytest

from dreamference.accounts.accounts_error import AccountsError
from dreamference.accounts.accounts_update_switch import UPDATE_FILE, UpdateSwitch

ADMIN = {"role": "admin", "service": False}


@pytest.mark.parametrize(
    "raw",
    [b"", b"{not json", b"null", b"[]", b'"on"', b'{"auto_update": "true"}', b'{"auto_update": 1}'],
)
def test_damaged_or_non_boolean_state_keeps_updates_off(tmp_path, raw):
    (tmp_path / UPDATE_FILE).write_bytes(raw)
    switch = UpdateSwitch(tmp_path)
    assert switch.enabled() is False
    assert switch.serve_update(True) is False
    assert switch.serve_update(False) is True  # a first install is never gated


def test_a_directory_in_place_of_the_file_keeps_updates_off(tmp_path):
    (tmp_path / UPDATE_FILE).mkdir()
    switch = UpdateSwitch(tmp_path)
    assert switch.enabled() is False
    assert switch.serve_update(True) is False


@pytest.mark.skipif(not hasattr(os, "symlink"), reason="needs symlinks")
def test_a_symlinked_state_file_is_not_followed(tmp_path):
    target = tmp_path / "elsewhere.json"
    target.write_text(json.dumps({"auto_update": True}))
    try:
        (tmp_path / UPDATE_FILE).symlink_to(target)
    except OSError:
        pytest.skip("symlinks not permitted")
    assert UpdateSwitch(tmp_path).enabled() is False


def test_an_admin_write_replaces_damaged_state(tmp_path):
    (tmp_path / UPDATE_FILE).write_bytes(b"{broken")
    switch = UpdateSwitch(tmp_path)
    switch.set(ADMIN, True)
    assert UpdateSwitch(tmp_path).enabled() is True
    assert json.loads((tmp_path / UPDATE_FILE).read_text()) == {"auto_update": True}


def test_set_coerces_to_a_real_boolean_and_off_survives_a_restart(tmp_path):
    switch = UpdateSwitch(tmp_path)
    switch.set(ADMIN, 1)  # type: ignore[arg-type]
    assert json.loads((tmp_path / UPDATE_FILE).read_text()) == {"auto_update": True}
    switch.set(ADMIN, 0)  # type: ignore[arg-type]
    assert UpdateSwitch(tmp_path).enabled() is False
    assert UpdateSwitch(tmp_path).serve_update(True) is False


def test_a_refused_actor_leaves_the_file_untouched(tmp_path):
    switch = UpdateSwitch(tmp_path)
    switch.set(ADMIN, True)
    before = (tmp_path / UPDATE_FILE).read_bytes()
    for actor in (None, {}, {"role": "admin", "service": True}, {"role": "user"}):
        with pytest.raises(AccountsError):
            switch.set(actor, False)
    assert (tmp_path / UPDATE_FILE).read_bytes() == before
    assert switch.enabled() is True


def test_the_folder_is_made_on_the_first_write(tmp_path):
    folder = tmp_path / "nested" / "policy"
    switch = UpdateSwitch(folder)
    assert switch.enabled() is False
    switch.set(ADMIN, True)
    assert UpdateSwitch(folder).enabled() is True
