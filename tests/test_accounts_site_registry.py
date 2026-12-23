"""RS-10: the account's site registry - one primary, secondaries over the overlay."""

import json

import pytest

from dreamference.accounts.accounts_error import AccountsError
from dreamference.accounts.accounts_site_registry import SITES_FILE, SiteRegistry


def registry(tmp_path):
    return SiteRegistry(tmp_path)


def test_set_primary_then_lookup(tmp_path):
    reg = registry(tmp_path)
    reg.set_primary("acct", "node-1")
    assert reg.primary_of("acct") == "node-1"
    assert reg.secondaries_of("acct") == {}
    document = json.loads((tmp_path / SITES_FILE).read_text())
    assert document == {"acct": {"primary": "node-1", "secondaries": {}}}


def test_set_primary_same_node_twice(tmp_path):
    reg = registry(tmp_path)
    reg.set_primary("acct", "node-1")
    reg.set_primary("acct", "node-1")
    assert reg.primary_of("acct") == "node-1"


def test_second_primary_refused(tmp_path):
    reg = registry(tmp_path)
    reg.set_primary("acct", "node-1")
    with pytest.raises(AccountsError):
        reg.set_primary("acct", "node-2")
    assert reg.primary_of("acct") == "node-1"


def test_join_as_secondary(tmp_path):
    reg = registry(tmp_path)
    reg.set_primary("acct", "node-1")
    reg.join("acct", "node-2", "site-a", over_overlay=True)
    assert reg.secondaries_of("acct") == {"node-2": "site-a"}
    assert reg.primary_of("acct") == "node-1"


def test_join_without_primary_refused(tmp_path):
    reg = registry(tmp_path)
    with pytest.raises(AccountsError):
        reg.join("acct", "node-2", "site-a", over_overlay=True)


def test_join_the_primary_itself_refused(tmp_path):
    reg = registry(tmp_path)
    reg.set_primary("acct", "node-1")
    with pytest.raises(AccountsError):
        reg.join("acct", "node-1", "site-a", over_overlay=True)


def test_join_without_overlay_refused(tmp_path):
    reg = registry(tmp_path)
    reg.set_primary("acct", "node-1")
    with pytest.raises(AccountsError):
        reg.join("acct", "node-2", "site-a", over_overlay=False)


def test_lookup_missing_account(tmp_path):
    reg = registry(tmp_path)
    assert reg.primary_of("acct") is None
    assert reg.secondaries_of("acct") == {}


def test_valid_rejects_bad_entries():
    valid = {"primary": "node-1", "secondaries": {"node-2": "site-a"}}
    assert SiteRegistry.valid("acct", valid)
    assert not SiteRegistry.valid("acct", {"primary": "", "secondaries": {}})
    assert not SiteRegistry.valid("acct", {"primary": "node-1", "secondaries": None})
    assert not SiteRegistry.valid(
        "acct", {"primary": "node-1", "secondaries": {"node-1": "site-a"}}
    )
    assert not SiteRegistry.valid("acct", {"primary": "node-1", "secondaries": {"n2": ""}})
    assert not SiteRegistry.valid("acct", "not-a-dict")
    assert not SiteRegistry.valid("", valid)


def test_damaged_document_refused(tmp_path):
    reg = registry(tmp_path)
    reg.path.write_text(json.dumps({"acct": {"primary": "n1", "secondaries": {}}}))
    reg.path.write_text(json.dumps(["not", "a", "dict"]))
    with pytest.raises(AccountsError):
        reg.primary_of("acct")


def test_set_primary_refuses_node_that_is_secondary(tmp_path):
    reg = registry(tmp_path)
    reg.set_primary("acct", "node-1")
    reg.join("acct", "node-2", "site-a", over_overlay=True)
    with pytest.raises(AccountsError):
        reg.set_primary("acct", "node-2")
