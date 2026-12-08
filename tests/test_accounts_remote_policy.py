"""Remote sessions RS-4, RS-5, RS-8, RS-9, RS-10 (specs/DREAMFERENCE_RAGON_REMOTE_SESSIONS.md §14.2).

Stand-ins only: a folder, a fake clock and role dictionaries. No network, no account, no node.
"""

import ast
import stat
from pathlib import Path

import pytest

from dreamference.accounts import accounts_feedback_store as feedback_module
from dreamference.accounts import accounts_update_switch as update_module
from dreamference.accounts.accounts_attach_route import AttachRoute
from dreamference.accounts.accounts_error import AccountsError
from dreamference.accounts.accounts_feedback_store import FeedbackStore
from dreamference.accounts.accounts_site_registry import SiteRegistry
from dreamference.accounts.accounts_update_switch import UpdateSwitch

ADMIN = {"username": "root", "role": "admin", "service": 0}
USER = {"username": "bob", "role": "user", "service": 0}
NODE_ADMIN = {"username": "ragon-node-x", "role": "admin", "service": 1}


class Clock:
    def __init__(self):
        self.now = 1_000_000.0

    def __call__(self):
        return self.now


def test_rs4_feedback_is_readable_by_admins_only(tmp_path):
    store = FeedbackStore(tmp_path)
    store.submit("u2", "bob", "the tab key does nothing")
    assert [e["text"] for e in store.list(ADMIN)] == ["the tab key does nothing"]
    for actor in (USER, NODE_ADMIN, None, {"role": "admin", "service": 1}):
        with pytest.raises(AccountsError):
            store.list(actor)


def test_rs4_feedback_is_kept_30_days_then_dropped(tmp_path):
    clock = Clock()
    store = FeedbackStore(tmp_path, clock)
    store.submit("u2", "bob", "old")
    clock.now += 29 * 86400
    store.submit("u2", "bob", "new")
    assert len(store.list(ADMIN)) == 2
    clock.now += 2 * 86400
    assert [e["text"] for e in store.list(ADMIN)] == ["new"]
    assert store.purge() == 1
    assert store.purge() == 0


def test_rs4_feedback_file_is_private_and_input_is_bounded(tmp_path):
    store = FeedbackStore(tmp_path)
    store.submit("u2", "bob", "x")
    assert stat.S_IMODE(store.path.stat().st_mode) == 0o600
    with pytest.raises(AccountsError):
        store.submit("u2", "bob", "  ")
    with pytest.raises(AccountsError):
        store.submit("u2", "bob", "x" * (feedback_module.FEEDBACK_LIMIT + 1))


def test_rs4_the_feedback_module_has_no_network_code():
    tree = ast.parse(Path(feedback_module.__file__).read_text())
    names = {n.names[0].name.split(".")[0] for n in ast.walk(tree) if isinstance(n, ast.Import)}
    names |= {
        n.module.split(".")[0] for n in ast.walk(tree) if isinstance(n, ast.ImportFrom) and n.module
    }
    assert not names & {"socket", "ssl", "http", "urllib", "requests", "asyncio", "subprocess"}


def test_rs5_updates_are_off_until_an_admin_switches_them_on(tmp_path):
    switch = UpdateSwitch(tmp_path)
    assert not switch.enabled()
    assert not switch.serve_update(requested_by_node=True)
    assert switch.serve_update(requested_by_node=False)  # a first install is not an update
    with pytest.raises(AccountsError):
        switch.set(USER, True)
    assert not switch.enabled()
    switch.set(ADMIN, True)
    assert UpdateSwitch(tmp_path).serve_update(requested_by_node=True)
    switch.set(ADMIN, False)
    assert not switch.serve_update(requested_by_node=True)


def test_rs5_a_damaged_policy_file_means_off(tmp_path):
    (tmp_path / update_module.UPDATE_FILE).write_text('{"auto_update": "yes"')
    assert not UpdateSwitch(tmp_path).enabled()
    (tmp_path / update_module.UPDATE_FILE).write_text('{"auto_update": "true"}')
    assert not UpdateSwitch(tmp_path).enabled()


def test_rs8_nothing_encrypts_at_rest_and_the_files_are_plain_json(tmp_path):
    source = Path(feedback_module.__file__).read_text()
    for word in ("cryptography", "Fernet", "AES", "nacl", "ChaCha"):
        assert word not in source
    FeedbackStore(tmp_path).submit("u", "bob", "visible text")
    UpdateSwitch(tmp_path).set(ADMIN, True)
    assert b"visible text" in (tmp_path / feedback_module.FEEDBACK_FILE).read_bytes()
    assert b"auto_update" in (tmp_path / update_module.UPDATE_FILE).read_bytes()


def test_rs9_primary_down_bare_waits_and_says_so():
    route = AttachRoute.decide(None, primary_up=False, cached_bearer=True)
    assert route.kind == "wait" and "primary" in route.message and "waiting" in route.message


def test_rs9_explicit_secondary_attaches_with_cached_keys_only():
    assert AttachRoute.decide("n2.local", False, True).kind == "secondary"
    refused = AttachRoute.decide("n2.local", False, False)
    assert refused.kind == "refuse" and refused.message == "authentication server unreachable"
    assert AttachRoute.decide(None, True, False).kind == "primary"
    assert AttachRoute.decide("n2.local", True, False).kind == "primary"


def test_rs10_one_primary_per_account(tmp_path):
    sites = SiteRegistry(tmp_path)
    sites.set_primary("acct", "node-a")
    sites.set_primary("acct", "node-a")  # again, same node
    with pytest.raises(AccountsError):
        sites.set_primary("acct", "node-b")
    sites.set_primary("other", "node-b")  # another account has its own
    assert SiteRegistry(tmp_path).primary_of("acct") == "node-a"


def test_rs10_a_second_site_joins_as_secondaries_over_the_overlay(tmp_path):
    sites = SiteRegistry(tmp_path)
    with pytest.raises(AccountsError):
        sites.join("acct", "node-c", "office", True)  # no primary yet
    sites.set_primary("acct", "node-a")
    with pytest.raises(AccountsError):
        sites.join("acct", "node-c", "office", over_overlay=False)
    with pytest.raises(AccountsError):
        sites.join("acct", "node-a", "home", True)
    sites.join("acct", "node-c", "office", True)
    sites.join("acct", "node-d", "office", True)
    assert sites.secondaries_of("acct") == {"node-c": "office", "node-d": "office"}
    with pytest.raises(AccountsError):
        sites.set_primary("acct", "node-c")  # a secondary never becomes a second primary
    assert sites.primary_of("acct") == "node-a"


def test_rs9_client_sentences_are_the_nodes_sentences():
    """The Rust client (ragon-rs/src/remote_wait.rs) says what the node side says."""
    from dreamference.accounts.accounts_attach_route import WAITING

    source = (
        Path(__file__).resolve().parents[1] / "ragon-rs" / "src" / "remote_wait.rs"
    ).read_text()
    assert f'pub const WAITING: &str = "{WAITING}";' in source
    assert 'pub const UNREACHABLE: &str = "authentication server unreachable";' in source
    assert AttachRoute.decide(None, False, True).message == WAITING
    assert (
        AttachRoute.decide("wss://second.local:8000/", False, False).message
        == "authentication server unreachable"
    )
