"""Error paths of 0.9.11 accounts modules that their own tests leave open."""

import json
import socket
import time

import pytest

from dreamference.accounts.accounts_enterprise_error import EnterpriseError
from dreamference.accounts.accounts_enterprise_http import EnterpriseHttp
from dreamference.accounts.accounts_error import AccountsError
from dreamference.accounts.accounts_site_registry import SiteRegistry
from dreamference.accounts.accounts_update_switch import UpdateSwitch

ADMIN = {"role": "admin", "service": False}


def test_an_unresolvable_provider_name_is_provider_unreachable(monkeypatch):
    def fail(*args, **kwargs):
        raise socket.gaierror("no such name")

    monkeypatch.setattr(socket, "getaddrinfo", fail)
    with pytest.raises(EnterpriseError) as refused:
        EnterpriseHttp()("GET", "https://idp.invalid/x", {}, None, "", time.monotonic() + 5)
    assert refused.value.code == "provider-unreachable"


def test_private_addresses_pass_air_gap_mode(monkeypatch):
    found = [(socket.AF_INET, socket.SOCK_STREAM, 6, "", ("10.1.2.3", 443))]
    monkeypatch.setattr(socket, "getaddrinfo", lambda *a, **k: found)
    assert EnterpriseHttp(lambda: True).resolve("idp.internal", 443) == ["10.1.2.3"]


@pytest.mark.parametrize(
    "raw", ["{not json", '"yes"', "[]", "null", '{"auto_update": "yes"}', '{"auto_update": 1}']
)
def test_a_damaged_or_non_boolean_switch_file_means_off(tmp_path, raw):
    switch = UpdateSwitch(tmp_path)
    switch.path.write_text(raw)
    assert switch.enabled() is False
    assert switch.serve_update(True) is False
    assert switch.serve_update(False) is True


def test_an_admin_can_recover_a_damaged_switch_file(tmp_path):
    switch = UpdateSwitch(tmp_path)
    switch.path.write_text("{broken")
    switch.set(ADMIN, True)
    assert switch.enabled() is True


@pytest.mark.parametrize(
    "raw", ["{broken", "null", json.dumps({"a": {"primary": "p", "secondaries": {"p": "s"}}})]
)
def test_a_damaged_registry_is_never_overwritten_by_a_write(tmp_path, raw):
    registry = SiteRegistry(tmp_path)
    registry.path.write_text(raw)
    damaged = "The stored state is damaged; nothing was changed."
    with pytest.raises(AccountsError, match=damaged):
        registry.set_primary("acct", "node-1")
    assert registry.path.read_text() == raw
    with pytest.raises(AccountsError, match=damaged):
        registry.join("acct", "node-2", "site", over_overlay=True)
    assert registry.path.read_text() == raw


def test_a_registry_that_is_a_directory_is_refused(tmp_path):
    registry = SiteRegistry(tmp_path)
    registry.path.mkdir()
    with pytest.raises(AccountsError):
        registry.primary_of("acct")
