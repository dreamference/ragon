"""AccountsRemotePolicy routes and remote sessions RS-4, RS-5, RS-8, RS-9, RS-10.

The remote sessions are specs/DREAMFERENCE_RAGON_REMOTE_SESSIONS.md §14.2.
Stand-ins only: a folder, a fake clock and role dictionaries. No network, no account, no node.
"""

import ast
import stat
from pathlib import Path
from types import SimpleNamespace

import pytest

from dreamference.accounts import accounts_feedback_store as feedback_module
from dreamference.accounts import accounts_update_switch as update_module
from dreamference.accounts.accounts_attach_route import AttachRoute
from dreamference.accounts.accounts_error import AccountsError
from dreamference.accounts.accounts_feedback_store import FeedbackStore
from dreamference.accounts.accounts_remote_policy import PAGE_SIZE, AccountsRemotePolicy
from dreamference.accounts.accounts_site_registry import SiteRegistry
from dreamference.accounts.accounts_update_switch import UpdateSwitch
from dreamference.node.node_pairing import NodePairing

ADMIN = {"user_id": "u1", "username": "root", "role": "admin", "service": False}
MEMBER = {"user_id": "u2", "username": "kim", "role": "member", "service": False}
SERVICE = {"user_id": "n1", "username": "node", "role": "admin", "service": True}
USER = {"username": "bob", "role": "user", "service": 0}
NODE_ADMIN = {"username": "ragon-node-x", "role": "admin", "service": 1}


class Clock:
    def __init__(self):
        self.now = 1_000_000.0

    def __call__(self):
        return self.now


class FakeOauth:
    """Just the parts of AccountsOauth the policy routes call."""

    def __init__(self, folder: Path, user=None):
        self.store = SimpleNamespace(path=folder / "accounts.json")
        self.signer = SimpleNamespace(node_id="node-a")
        self.user = user

    def caller(self, headers, allow_admin_key=False):
        return None if self.user is None else (self.user, None)

    def unauthorized(self):
        return 401, {}, {"error": "unauthorized"}

    def api_error(self, status, code, message):
        return status, {}, {"error": code, "message": message}

    def parse_body(self, headers, body):
        import json

        return json.loads(body) if body else None


def _policy(tmp_path, user):
    return AccountsRemotePolicy(FakeOauth(tmp_path, user))


def _get(query=""):
    return {":method": "GET", ":query": query}


def test_feedback_requires_a_signed_in_caller(tmp_path):
    assert _policy(tmp_path, None).feedback_route(_get(), b"")[0] == 401


def test_any_member_can_submit_but_not_read(tmp_path):
    policy = _policy(tmp_path, MEMBER)
    status, _, body = policy.feedback_route({":method": "POST"}, b'{"text": "hi"}')
    assert status == 201 and body["id"]
    status, _, body = policy.feedback_route(_get(), b"")
    assert (status, body["error"]) == (403, "feedback_refused")


def test_empty_feedback_is_refused(tmp_path):
    status, _, body = _policy(tmp_path, MEMBER).feedback_route({":method": "POST"}, b"{}")
    assert (status, body["error"]) == (403, "feedback_refused")


def test_admin_pages_feedback_and_next_cursor(tmp_path):
    policy = _policy(tmp_path, ADMIN)
    for i in range(PAGE_SIZE + 2):
        policy.feedback.submit("u2", "kim", f"note {i}")
    _, headers, first = policy.feedback_route(_get(), b"")
    assert headers == {"Cache-Control": "no-store"}
    assert len(first["entries"]) == PAGE_SIZE and first["next"] == PAGE_SIZE
    _, _, second = policy.feedback_route(_get(f"offset={first['next']}"), b"")
    assert len(second["entries"]) == 2 and second["next"] is None


@pytest.mark.parametrize("offset", ["-1", "abc", "123456", "\uff11"])
def test_bad_offsets_are_rejected(tmp_path, offset):
    status, _, body = _policy(tmp_path, ADMIN).feedback_route(_get(f"offset={offset}"), b"")
    assert (status, body["error"]) == (400, "invalid_offset")


def test_a_blank_offset_means_the_first_page(tmp_path):
    assert _policy(tmp_path, ADMIN).feedback_route(_get("offset="), b"")[0] == 200


def test_update_switch_is_readable_by_anyone_and_off_by_default(tmp_path):
    assert _policy(tmp_path, None).update_route({":method": "GET"}, b"") == (
        200,
        {},
        {"enabled": False},
    )


def test_only_a_human_admin_changes_the_switch(tmp_path):
    post = {":method": "POST"}
    assert _policy(tmp_path, None).update_route(post, b'{"enabled": true}')[0] == 401
    for user in (MEMBER, SERVICE):
        assert _policy(tmp_path, user).update_route(post, b'{"enabled": true}')[0] == 403
    policy = _policy(tmp_path, ADMIN)
    assert policy.update_route(post, b'{"enabled": true}')[2] == {"enabled": True}
    assert policy.update_route({":method": "GET"}, b"")[2] == {"enabled": True}


@pytest.mark.parametrize("body", [b'{"enabled": "true"}', b'{"enabled": 1}', b"{}", b""])
def test_the_switch_needs_a_real_boolean(tmp_path, body):
    status, _, answer = _policy(tmp_path, ADMIN).update_route({":method": "POST"}, body)
    assert (status, answer["error"]) == (400, "invalid_request")


def test_register_primary_only_for_its_own_node(tmp_path):
    policy = _policy(tmp_path, ADMIN)
    assert policy.register({}, {"site_role": "primary"}, "node-a")[2] == {
        "node_id": "node-a",
        "site_role": "primary",
    }
    status, _, body = policy.register({}, {"site_role": "primary"}, "node-b")
    assert (status, body["error"]) == (403, "registration_refused")
    assert policy.register({}, {"site_role": "bogus"}, "node-a")[0] == 403


def test_register_requires_an_admin(tmp_path):
    assert _policy(tmp_path, None).register({}, {"site_role": "primary"}, "node-a")[0] == 401
    assert _policy(tmp_path, MEMBER).register({}, {"site_role": "primary"}, "node-a")[0] == 403


def test_secondary_joins_only_over_the_overlay_peer_address(tmp_path, monkeypatch):
    site = "peer." + NodePairing.overlay_domain()
    monkeypatch.setattr(
        NodePairing,
        "_monitor_overlay_peers",
        classmethod(lambda cls, names: {site: "100.101.102.103"}),
    )
    policy = _policy(tmp_path, ADMIN)
    policy.register({}, {"site_role": "primary"}, "node-a")
    fields = {"site_role": "secondary", "site": site}
    status, _, body = policy.register({"x-ragon-site-peer": "100.64.0.1"}, fields, "node-b")
    assert (status, body["error"]) == (403, "registration_refused")
    assert policy.register({"x-ragon-site-peer": "100.101.102.103"}, fields, "node-b")[0] == 200
    for bad in ("", None, "plain-host"):
        out = policy.register({}, {"site_role": "secondary", "site": bad}, "node-c")
        assert out[0] == 403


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
    import os

    if os.name == "nt":
        from dreamference.node.service_key import is_private_path

        assert is_private_path(store.path)
    else:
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


def _slow_write(monkeypatch, module):
    """Widens the read-check-write window so unlocked writers would overlap."""
    import time as _time

    real = module.write_json

    def slow(path, document):
        _time.sleep(0.05)
        real(path, document)

    monkeypatch.setattr(module, "write_json", slow)


def _run_threads(jobs):
    import threading

    results = [None] * len(jobs)
    barrier = threading.Barrier(len(jobs))

    def run(index, job):
        barrier.wait()
        try:
            results[index] = job()
        except AccountsError as error:
            results[index] = error

    threads = [threading.Thread(target=run, args=(i, j)) for i, j in enumerate(jobs)]
    for thread in threads:
        thread.start()
    for thread in threads:
        thread.join()
    return results


def test_rs10_simultaneous_primaries_exactly_one_wins(tmp_path, monkeypatch):
    from dreamference.accounts import accounts_site_registry as registry_module

    _slow_write(monkeypatch, registry_module)
    results = _run_threads(
        [lambda n=n: SiteRegistry(tmp_path).set_primary("acct", n) for n in ("a", "b", "c", "d")]
    )
    assert sum(r is None for r in results) == 1
    assert sum(isinstance(r, AccountsError) for r in results) == 3
    assert SiteRegistry(tmp_path).primary_of("acct") in {"a", "b", "c", "d"}


def test_rs10_simultaneous_joins_are_all_kept(tmp_path, monkeypatch):
    from dreamference.accounts import accounts_site_registry as registry_module

    SiteRegistry(tmp_path).set_primary("acct", "p")
    _slow_write(monkeypatch, registry_module)
    _run_threads(
        [lambda n=n: SiteRegistry(tmp_path).join("acct", n, "site", True) for n in ("a", "b", "c")]
    )
    assert set(SiteRegistry(tmp_path).secondaries_of("acct")) == {"a", "b", "c"}


@pytest.mark.parametrize("content", ["{not json", "[]", "null", ""])
def test_rs10_damaged_registry_refuses_every_write_and_keeps_the_file(tmp_path, content):
    path = tmp_path / "sites.json"
    path.write_text(content)
    sites = SiteRegistry(tmp_path)
    with pytest.raises(AccountsError):
        sites.set_primary("acct", "intruder")
    with pytest.raises(AccountsError):
        sites.join("acct", "n", "s", True)
    with pytest.raises(AccountsError):
        sites.primary_of("acct")
    assert path.read_text() == content


def test_rs10_unreadable_registry_is_not_first_use(tmp_path):
    (tmp_path / "sites.json").mkdir()
    with pytest.raises(AccountsError):
        SiteRegistry(tmp_path).set_primary("acct", "intruder")


def test_rs10_first_use_is_an_empty_registry(tmp_path):
    assert SiteRegistry(tmp_path).primary_of("acct") is None
    SiteRegistry(tmp_path).set_primary("acct", "a")


def test_rs4_simultaneous_submissions_are_all_kept(tmp_path, monkeypatch):
    _slow_write(monkeypatch, feedback_module)
    ids = _run_threads(
        [lambda n=n: FeedbackStore(tmp_path).submit("u", "bob", f"text {n}") for n in range(5)]
    )
    stored = {e["id"] for e in FeedbackStore(tmp_path).list({"role": "admin"})}
    assert stored == set(ids)


def test_rs4_a_purge_does_not_drop_a_concurrent_upload(tmp_path, monkeypatch):
    now = [1000.0]
    store = FeedbackStore(tmp_path, lambda: now[0])
    store.submit("u", "bob", "old")
    now[0] += 31 * 86400
    _slow_write(monkeypatch, feedback_module)
    results = _run_threads([store.purge, lambda: store.submit("u", "bob", "new")])
    texts = [e["text"] for e in store.list({"role": "admin"})]
    assert texts == ["new"]
    assert results[0] in (0, 1)


@pytest.mark.parametrize("content", ["{broken", '{"a": 1}'])
def test_rs4_damaged_feedback_is_never_overwritten(tmp_path, content):
    path = tmp_path / "feedback.json"
    path.write_text(content)
    store = FeedbackStore(tmp_path)
    with pytest.raises(AccountsError):
        store.submit("u", "bob", "hello")
    with pytest.raises(AccountsError):
        store.purge()
    with pytest.raises(AccountsError):
        store.list({"role": "admin"})
    assert path.read_text() == content


@pytest.mark.parametrize(
    "record",
    [
        None,
        {},
        {"primary": [], "secondaries": {}},
        {"primary": "p", "secondaries": {"p": "home"}},
        {"primary": "p", "secondaries": {"s": []}},
    ],
)
def test_nested_damage_preserves_other_accounts(tmp_path, record):
    import json

    registry = SiteRegistry(tmp_path)
    raw = json.dumps({"old": record}).encode()
    registry.path.write_bytes(raw)
    with pytest.raises(AccountsError):
        registry.set_primary("new", "p")
    assert registry.path.read_bytes() == raw


def test_policy_lock_uses_portable_backend(tmp_path, monkeypatch):
    from dreamference.config.file_lock import FileLock

    calls = []
    monkeypatch.setattr(FileLock, "lock", lambda stream: calls.append(stream.fileno()))
    monkeypatch.setattr(FileLock, "unlock", lambda stream: None)
    SiteRegistry(tmp_path).set_primary("acct", "primary")
    assert len(calls) == 1


def test_dangling_registry_link_is_not_first_use(tmp_path):
    registry = SiteRegistry(tmp_path)
    registry.path.symlink_to(tmp_path / "absent")
    with pytest.raises(AccountsError):
        registry.set_primary("acct", "node")
    assert registry.path.is_symlink()


def test_oversize_state_or_symlink_lock_cannot_change_registry(tmp_path, monkeypatch):
    from dreamference.accounts import accounts_remote_io as policy

    registry = SiteRegistry(tmp_path)
    registry.set_primary("acct", "node")
    original = registry.path.read_bytes()
    monkeypatch.setattr(policy, "STATE_LIMIT", len(original) - 1)
    with pytest.raises(AccountsError):
        registry.set_primary("other", "new")
    assert registry.path.read_bytes() == original
    lock = registry.path.with_name(f".{registry.path.name}.lock")
    lock.unlink()
    lock.symlink_to(registry.path)
    with pytest.raises((OSError, AccountsError)):
        registry.set_primary("other", "new")
    assert registry.path.read_bytes() == original


def test_remote_policy_imports_without_posix_locking():
    import subprocess
    import sys

    result = subprocess.run(
        [
            sys.executable,
            "-c",
            "import sys; sys.modules['fcntl'] = None; "
            "from dreamference.accounts.accounts_remote_io import exclusive",
        ],
        capture_output=True,
        timeout=10,
        check=False,
    )
    assert result.returncode == 0, result.stderr.decode()


def test_rs9_client_sentences_are_the_nodes_sentences():
    """The Rust client (ragon-rs/src/remote_wait.rs) says what the node side says."""
    from dreamference.accounts.accounts_attach_route import WAITING, AttachRoute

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
