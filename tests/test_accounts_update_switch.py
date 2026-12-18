"""RS-5: `UpdateSwitch` gates a node update on an admin's switch."""

import pytest

from dreamference.accounts.accounts_error import AccountsError
from dreamference.accounts.accounts_remote_io import NOT_ADMIN
from dreamference.accounts.accounts_update_switch import UPDATE_FILE, UpdateSwitch

ADMIN = {"role": "admin", "service": False}
USER = {"role": "user", "service": False}
NODE = {"role": "admin", "service": True}


def test_update_switch_default_state(tmp_path):
    switch = UpdateSwitch(tmp_path)
    assert not switch.path.exists()
    assert switch.enabled() is False
    # A first install is never gated; only a node-requested update is.
    assert switch.serve_update(False) is True
    assert switch.serve_update(True) is False


def test_update_switch_toggling(tmp_path):
    switch = UpdateSwitch(tmp_path)
    switch.set(ADMIN, True)
    assert switch.enabled() is True
    assert switch.serve_update(True) is True
    assert switch.serve_update(False) is True
    switch.set(ADMIN, False)
    assert switch.enabled() is False
    assert switch.serve_update(True) is False


def test_update_switch_persists_across_reads(tmp_path):
    switch = UpdateSwitch(tmp_path)
    switch.set(ADMIN, True)
    data = (tmp_path / UPDATE_FILE).read_text()
    assert "true" in data
    fresh = UpdateSwitch(tmp_path)
    assert fresh.enabled() is True
    assert fresh.serve_update(True) is True
    fresh.set(ADMIN, False)
    assert UpdateSwitch(tmp_path).enabled() is False


@pytest.mark.parametrize("actor", [None, USER, NODE, {}, {"role": "user", "service": False}])
def test_update_switch_refuses_non_admins(tmp_path, actor):
    switch = UpdateSwitch(tmp_path)
    with pytest.raises(AccountsError, match=NOT_ADMIN):
        switch.set(actor, True)
    assert switch.enabled() is False
