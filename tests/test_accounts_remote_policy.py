"""AccountsRemotePolicy: feedback paging, update-switch and site registration routes (no network)."""

from pathlib import Path
from types import SimpleNamespace

import pytest

from dreamference.accounts.accounts_remote_policy import PAGE_SIZE, AccountsRemotePolicy
from dreamference.node.node_pairing import NodePairing

ADMIN = {"user_id": "u1", "username": "root", "role": "admin", "service": False}
MEMBER = {"user_id": "u2", "username": "kim", "role": "member", "service": False}
SERVICE = {"user_id": "n1", "username": "node", "role": "admin", "service": True}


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
