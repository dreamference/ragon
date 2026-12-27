"""Company sign-in, lane 1 (specs/DREAMFERENCE_ENTERPRISE_AUTH.md §2, §3, §7 "Protocol and trust").

Deterministic clocks and keys, and an in-process provider (tests/enterprise_fake_provider.py).
"""

import argparse
import http.client
import io
import ipaddress
import json
import os
import secrets
import socket
import sqlite3
import threading
import time
import urllib.parse
from concurrent.futures import ThreadPoolExecutor
from contextlib import closing, contextmanager
from types import SimpleNamespace

import pytest
from enterprise_fake_provider import CLIENT_ID, ISSUER, Clock, FakeProvider

from dreamference.accounts import accounts_parallel_server
from dreamference.accounts.accounts_enterprise_admin import AccountsEnterpriseAdmin
from dreamference.accounts.accounts_enterprise_error import EnterpriseError
from dreamference.accounts.accounts_enterprise_flow import CALLBACK_PATH
from dreamference.accounts.accounts_enterprise_identity import EnterpriseIdentity
from dreamference.accounts.accounts_enterprise_limiter import EnterpriseLimiter
from dreamference.accounts.accounts_enterprise_provider import EnterpriseProvider
from dreamference.accounts.accounts_enterprise_refusal import EnterpriseRefusal
from dreamference.accounts.accounts_enterprise_store import AccountsEnterpriseStore
from dreamference.accounts.accounts_jwt import AccountsJwt
from dreamference.accounts.accounts_oauth import AccountsOauth
from dreamference.accounts.accounts_service import LISTEN_HOST, AccountsService
from dreamference.accounts.accounts_store import AccountsStore

WEB = "https://primary.local:3100"
CALLBACK = WEB + "/auth/enterprise/callback"
# Only a request that never gets its answer takes this long: a busy machine needs seconds for one
# password. The fake provider holds its answer longer, so a request that waits for it is caught.
ANSWER_S = 30
HELD_S = 3 * ANSWER_S


class MemoryIdentity(EnterpriseIdentity):
    """A test-only link table: subjects to users, and the refresh tokens handed over."""

    def __init__(self) -> None:
        self.users: dict[tuple[str, str], dict] = {}
        self.refresh: dict[tuple[str, str], str] = {}

    def resolve_user(self, iss, sub, claims):
        return self.users.get((iss, sub)) or EnterpriseRefusal("no-link", "Not linked.")

    def store_provider_refresh(self, iss, sub, token):
        self.refresh[(iss, sub)] = token


class Node:
    """A primary with its provider configured, staged and not yet tested."""

    def __init__(self, path) -> None:
        self.path = path
        self.clock = Clock()
        self.secret = "canary-client-secret-" + secrets.token_urlsafe(24)
        self.provider = FakeProvider(self.clock, self.secret)
        self.audit: list[str] = []
        self.logs: list[str] = []
        self.answers: list[str] = []
        self.identity = MemoryIdentity()
        self.restart()
        self.state.edit(issuer=ISSUER, client_id=CLIENT_ID, secret=self.secret)
        self.state.edit(endpoints=self.flow.provider.discover(ISSUER, ""), approved=True)

    def restart(self) -> None:
        """A new service process over the same files."""
        self.store = AccountsStore(self.path, "primary", audit_sink=self.audit.append)
        signer = AccountsJwt(self.path.parent / "signing-key.pem", "https://primary.local:8000")
        self.oauth = AccountsOauth(self.store, signer, log=self.logs.append)
        self.flow = self.oauth.enterprise
        self.state = self.flow.state
        self.state.clock = self.clock
        self.flow.provider = EnterpriseProvider(self.provider, self.clock)
        self.flow.identity = self.identity

    def post(self, step: str, **fields) -> tuple[int, dict]:
        status, _headers, answer = self.oauth.handle(
            "POST",
            f"/internal/enterprise/{step}",
            {"content-type": "application/json", "x-ragon-peer": "192.0.2.7"},
            json.dumps(fields).encode(),
        )
        self.answers.append(json.dumps(answer) if step != "handoff" else "")
        return status, answer

    def start(self, purpose="test") -> dict:
        fields = {"purpose": purpose}
        if purpose == "test":
            fields["ticket"] = self.state.make_ticket(self.state.staged_or_active()["revision"])
        status, answer = self.post("start", **fields)
        assert status == 200, answer
        return answer

    def finish(self, started, handle=None, **changes) -> dict:
        query = self.provider.authorize(started["authorization_url"])
        query.update(changes)
        return self.post("callback", handle=handle or started["handle"], **query)[1]

    def pass_test(self) -> None:
        assert self.finish(self.start())["ok"]
        self.state.set_state("mode", "optional")

    def link(self, name="alice") -> dict:
        user = self.store.create_user(name, "a long enough password")
        self.identity.users[(ISSUER, self.provider.subject)] = user
        return user


def assert_company_sign_in(node: Node, user: dict) -> None:
    """Complete a provider sign-in and verify the resulting local session."""
    started = node.start("signin")
    answer = node.finish(started)
    assert answer["ok"], answer
    status, tokens = node.post("handoff", handle=started["handle"])
    assert status == 200
    assert node.oauth.signer.verify(tokens["access_token"])["sub"] == user["user_id"]


@pytest.fixture
def node(tmp_path):
    return Node(tmp_path / "accounts.db")


@pytest.fixture
def operator(node):
    store = AccountsStore(node.path, "primary")
    try:
        yield AccountsEnterpriseStore(store)
    finally:
        store.db.close()


def _post_accounts(port, path, fields):
    with closing(http.client.HTTPConnection(LISTEN_HOST, port, timeout=ANSWER_S)) as connection:
        connection.request("POST", path, json.dumps(fields), {"Content-Type": "application/json"})
        answer = connection.getresponse()
        return answer.status, json.loads(answer.read())


def _callback_fields(node):
    started = node.start("signin")
    return {"handle": started["handle"], **node.provider.authorize(started["authorization_url"])}


@contextmanager
def _hold_provider_response(node, monkeypatch, fields):
    entered = threading.Event()
    release = threading.Event()
    token = node.provider.token

    def hold_first_exchange(headers, body):
        form = dict(urllib.parse.parse_qsl(body.decode()))
        if form.get("code") == fields["code"]:
            entered.set()
            assert release.wait(HELD_S), "test never released the fake provider"
        return token(headers, body)

    monkeypatch.setattr(node.provider, "token", hold_first_exchange)
    with AccountsService.server(node.oauth, port=0) as service, ThreadPoolExecutor(2) as clients:
        thread = threading.Thread(target=service.serve_forever, daemon=True)
        thread.start()
        port = service.server_address[1]
        try:
            callback = clients.submit(_post_accounts, port, CALLBACK_PATH, fields)
            assert entered.wait(ANSWER_S), "company sign-in did not reach the fake provider"
            yield port, release, callback, clients
        finally:
            release.set()
            service.shutdown()
            thread.join(timeout=ANSWER_S)


def _password_fields(node):
    password = "another sufficiently long passphrase"
    node.store.create_user("local-user", password)
    return {
        "grant_type": "password",
        "username": "local-user",
        "password": password,
        "client_id": "ragon-web",
    }


def test_password_sign_in_while_company_provider_waits(node, monkeypatch):
    node.pass_test()
    node.link()
    local = _password_fields(node)
    with _hold_provider_response(node, monkeypatch, _callback_fields(node)) as blocked:
        port, release, callback, clients = blocked
        status, tokens = clients.submit(_post_accounts, port, "/oauth/token", local).result(
            timeout=ANSWER_S
        )
        assert status == 200 and tokens["access_token"]
        assert not callback.done()
        release.set()
        assert callback.result(timeout=ANSWER_S)[1]["ok"] is True


def test_a_second_company_callback_waits_its_turn_and_succeeds(node, monkeypatch):
    node.pass_test()
    node.link()
    first, second = _callback_fields(node), _callback_fields(node)
    with _hold_provider_response(node, monkeypatch, first) as blocked:
        port, release, callback, clients = blocked
        waiting = clients.submit(_post_accounts, port, CALLBACK_PATH, second)
        with pytest.raises(TimeoutError):
            waiting.result(timeout=1)
        release.set()
        assert callback.result(timeout=ANSWER_S)[1]["ok"] is True
        assert waiting.result(timeout=ANSWER_S)[1]["ok"] is True


def test_a_callback_beyond_the_queue_is_refused_and_can_be_sent_again(node, monkeypatch):
    monkeypatch.setattr(accounts_parallel_server, "MAX_CALLBACKS", 1)
    node.pass_test()
    node.link()
    first, second = _callback_fields(node), _callback_fields(node)
    with _hold_provider_response(node, monkeypatch, first) as blocked:
        port, release, callback, clients = blocked
        status, answer = clients.submit(_post_accounts, port, CALLBACK_PATH, second).result(
            timeout=ANSWER_S
        )
        assert status == 503 and answer["error"]["code"] == "provider_busy"
        release.set()
        assert callback.result(timeout=ANSWER_S)[1]["ok"] is True
        assert _post_accounts(port, CALLBACK_PATH, second)[1]["ok"] is True


def test_a_provider_that_breaks_off_frees_its_turn_for_the_next_callback(node, monkeypatch):
    monkeypatch.setattr(accounts_parallel_server, "MAX_CALLBACKS", 1)
    node.pass_test()
    node.link()
    local = _password_fields(node)
    first, second = _callback_fields(node), _callback_fields(node)
    token = node.provider.token

    def broken_line(headers, body):
        if dict(urllib.parse.parse_qsl(body.decode())).get("code") == first["code"]:
            raise EnterpriseError("provider-unreachable", "The provider could not be reached.")
        return token(headers, body)

    monkeypatch.setattr(node.provider, "token", broken_line)
    with _hold_provider_response(node, monkeypatch, first) as blocked:
        port, release, callback, _clients = blocked
        release.set()
        status, answer = callback.result(timeout=ANSWER_S)
        assert status == 200 and answer["ok"] is False
        assert answer["reason"] == "provider-unreachable"
        assert _post_accounts(port, "/internal/enterprise/handoff", first)[0] == 400
        assert _post_accounts(port, "/oauth/token", local)[0] == 200
        assert _post_accounts(port, CALLBACK_PATH, second)[1]["ok"] is True


def test_a_connection_beyond_the_cap_waits_instead_of_being_dropped(node, monkeypatch):
    monkeypatch.setattr(accounts_parallel_server, "MAX_CONNECTIONS", 1)
    node.pass_test()
    node.link()
    local = _password_fields(node)
    with _hold_provider_response(node, monkeypatch, _callback_fields(node)) as blocked:
        port, release, callback, clients = blocked
        queued = clients.submit(_post_accounts, port, "/oauth/token", local)
        with pytest.raises(TimeoutError):
            queued.result(timeout=1)
        release.set()
        assert callback.result(timeout=ANSWER_S)[1]["ok"] is True
        assert queued.result(timeout=ANSWER_S)[0] == 200


def test_disabling_company_sign_in_during_provider_wait_cancels_the_callback(node, monkeypatch):
    node.pass_test()
    node.link()
    fields = _callback_fields(node)
    with _hold_provider_response(node, monkeypatch, fields) as blocked:
        port, release, callback, _clients = blocked
        node.state.set_state("mode", "off")
        release.set()
        status, answer = callback.result(timeout=ANSWER_S)
        assert status == 200 and answer["ok"] is False and answer["reason"] == "off"
        assert (
            _post_accounts(port, "/internal/enterprise/handoff", {"handle": fields["handle"]})[0]
            == 400
        )


def test_the_redirect_carries_the_code_flow_with_s256_state_and_nonce(node):
    url = urllib.parse.urlsplit(node.start()["authorization_url"])
    query = dict(urllib.parse.parse_qsl(url.query))

    assert f"{url.scheme}://{url.netloc}{url.path}" == ISSUER + "/auth"
    assert query["response_type"] == "code"
    assert query["redirect_uri"] == CALLBACK
    assert query["scope"] == "openid offline_access profile"
    assert query["code_challenge_method"] == "S256"
    assert len(query["state"]) >= 40
    assert len(query["nonce"]) >= 40
    assert len(query["code_challenge"]) == 43


@pytest.mark.parametrize("purpose", ["signin", "test"])
@pytest.mark.parametrize(
    ("level", "destination", "error"),
    [
        ("on", "public", "airgapped"),
        ("on", "mixed", "airgapped"),
        ("on", "unresolved", "provider-unreachable"),
        ("on", "internal", None),
        ("off", "public", None),
    ],
)
def test_air_gap_applies_to_provider_redirects(
    node, monkeypatch, purpose, level, destination, error
):
    node.pass_test()
    fields = {"purpose": purpose}
    if purpose == "test":
        fields["ticket"] = node.state.make_ticket(node.state.config("active")["revision"])

    local = str(ipaddress.IPv4Address(socket.INADDR_LOOPBACK))
    global_unicast = str(ipaddress.IPv6Address(1 << 125))
    answers = {
        "internal": [(socket.AF_INET, local)],
        "public": [(socket.AF_INET6, global_unicast)],
        "mixed": [(socket.AF_INET, local), (socket.AF_INET6, global_unicast)],
    }

    def lookup(host, port, **kwargs):
        assert host == urllib.parse.urlsplit(ISSUER).hostname
        assert port == 443
        assert kwargs == {"type": socket.SOCK_STREAM}
        assert level == "on", "Switching the air gap off should not require DNS for a redirect"
        if destination == "unresolved":
            raise socket.gaierror(socket.EAI_NONAME, "synthetic lookup failed")
        return [
            (family, socket.SOCK_STREAM, 0, "", (address, port))
            for family, address in answers[destination]
        ]

    monkeypatch.setenv("DREAMFERENCE_RAGON_AIRGAPPED", level)
    monkeypatch.setattr(socket, "getaddrinfo", lookup)
    status, answer = node.post("start", **fields)

    if error is None:
        assert status == 200
        assert answer["authorization_url"].startswith(ISSUER + "/auth?")
    else:
        assert status == 400
        assert answer["error"] == error
        assert "authorization_url" not in answer
        assert "handle" not in answer


def test_a_passing_test_activates_the_revision_and_makes_nothing_else(node):
    users = node.store.list_users()
    answer = node.finish(node.start())

    assert answer["ok"], answer
    assert answer["identity"] == {"issuer": ISSUER, "subject": "su…01", "assignment": "off"}
    assert node.state.config("active")["issuer"] == ISSUER
    assert node.state.config("staged") is None
    assert node.store.list_users() == users
    assert node.store.db.execute("SELECT COUNT(*) FROM tokens").fetchone()[0] == 0
    assert node.identity.refresh == {}
    assert [url.rsplit("/", 1)[-1] for _m, url in node.provider.calls].count("token") == 2
    assert node.state.mode() == "off"
    assert node.finish(node.start())["ok"]


@pytest.mark.parametrize(
    ("changes", "reason"),
    [
        ({"token_changes": {"refresh_token": None}}, "no-refresh-token"),
        ({"token_changes": {"id_token": None}}, "no-id-token"),
        ({"userinfo_subject": "another", "claim_changes": {}}, "subject-changed"),
    ],
)
def test_a_failing_test_keeps_the_active_revision(node, changes, reason):
    node.pass_test()
    active = node.state.config("active")["revision"]
    node.state.edit(label="new label")
    if reason == "subject-changed":
        # The refresh answers without an ID token, so userinfo decides.
        original = node.provider.token

        def token(headers, body):
            status, answer = original(headers, body)
            if b"grant_type=refresh_token" in body:
                answer.pop("id_token")
            return status, answer

        node.provider.token = token
    for name, value in changes.items():
        setattr(node.provider, name, value)

    answer = node.finish(node.start())

    assert answer["reason"] == reason
    assert node.state.config("active")["revision"] == active
    assert node.state.config("staged")["label"] == "new label"


def test_an_edit_during_a_test_voids_it(node):
    started = node.start()
    node.state.edit(label="changed meanwhile")

    assert node.finish(started)["reason"] == "changed"
    assert node.state.config("active") is None


def test_concurrent_provider_edits_use_distinct_revisions(node, operator, monkeypatch):
    operator.db.execute("PRAGMA busy_timeout = 0")
    original = node.state.state
    competing_edit = None

    def read_state(name, default=""):
        nonlocal competing_edit
        value = original(name, default)
        if name == "revision":
            # Try the other connection before the first edit writes its revision.
            try:
                competing_edit = operator.edit(label="operator label")
            except sqlite3.OperationalError as error:
                if error.sqlite_errorcode != sqlite3.SQLITE_BUSY:
                    raise
        return value

    monkeypatch.setattr(node.state, "state", read_state)
    first = node.state.edit(client_id="new-client")
    second = competing_edit or operator.edit(label="operator label")

    assert second["revision"] == first["revision"] + 1
    assert second["client_id"] == "new-client"
    assert node.state.config("staged") == second


def test_a_late_test_cannot_pass_after_another_revision_becomes_active(node, operator, monkeypatch):
    started = node.start()
    original = node.provider.token
    replacement = None

    def token(headers, body):
        nonlocal replacement
        result = original(headers, body)
        if b"grant_type=refresh_token" in body:
            replacement = operator.edit(label="new settings")
            assert operator.activate(replacement)
        return result

    monkeypatch.setattr(node.provider, "token", token)
    answer = node.finish(started)

    assert replacement is not None
    assert answer["reason"] == "changed"
    assert node.state.config("active") == replacement
    assert node.state.config("staged") is None


def test_a_changed_issuer_or_ca_drops_the_approval(node):
    node.pass_test()
    staged = node.state.edit(issuer="https://other.test")

    assert staged["endpoints"] is None
    assert not staged["approved"]
    assert node.state.config("active")["approved"]


def test_a_ticket_works_once_and_expires(node):
    ticket = node.state.make_ticket(node.state.config("staged")["revision"])

    assert node.post("start", purpose="test", ticket=ticket)[0] == 200
    assert node.post("start", purpose="test", ticket=ticket)[1]["error"] == "ticket"
    late = node.state.make_ticket(node.state.config("staged")["revision"])
    node.clock.now += 301
    assert node.post("start", purpose="test", ticket=late)[1]["error"] == "ticket"
    assert node.post("start", purpose="test")[1]["error"] == "ticket"


def test_unapproved_endpoints_are_never_used(node):
    node.state.edit(approved=False)
    node.provider.calls.clear()
    ticket = node.state.make_ticket(node.state.config("staged")["revision"])

    assert node.post("start", purpose="test", ticket=ticket)[1]["error"] == "not-configured"
    assert node.provider.calls == []


def test_sign_in_needs_the_mode_an_active_revision_and_a_registered_return(node):
    assert node.post("start", purpose="signin")[1]["error"] == "off"
    node.state.set_state("mode", "optional")
    assert node.post("start", purpose="signin")[1]["error"] == "changed"
    node.pass_test()
    assert node.post("start", return_to="https://evil.test/")[1]["error"] == "return-target"
    assert node.post("start", purpose="other")[1]["error"] == "purpose"


def test_the_default_resolver_refuses_every_sign_in(node):
    node.pass_test()
    node.flow.identity = EnterpriseIdentity()

    answer = node.finish(node.start("signin"))

    assert not answer["ok"]
    # An unlinked identity: on a node without an admin it gets nothing, not even a first sign-in.
    assert answer["reason"] == "no-admin"
    assert node.store.db.execute("SELECT COUNT(*) FROM tokens").fetchone()[0] == 0


def test_a_linked_person_gets_one_ordinary_session_handed_to_that_browser_once(node):
    node.pass_test()
    user = node.link()
    started = node.start("signin")

    answer = node.finish(started)

    assert answer["ok"], answer
    assert answer["return_to"] == "/signin?company=1"
    assert "username" not in answer
    assert "access_token" not in answer
    assert node.identity.refresh[(ISSUER, "subject-0001")].startswith("provider-refresh-")
    assert node.store.db.execute("SELECT COUNT(*) FROM tokens").fetchone()[0] == 0
    assert node.post("handoff", handle="someone else")[0] == 400
    status, tokens = node.post("handoff", handle=started["handle"])
    assert status == 200
    claims = node.oauth.signer.verify(tokens["access_token"])
    assert claims["sub"] == user["user_id"]
    assert claims["aud"] == "ragon-web"
    assert node.post("handoff", handle=started["handle"])[0] == 400
    assert "user=alice event=oidc-signin client=web result=ok" in node.audit


def test_the_waiting_session_expires(node):
    node.pass_test()
    node.link()
    started = node.start("signin")
    node.finish(started)
    node.clock.now += 61

    assert node.post("handoff", handle=started["handle"])[0] == 400


def test_a_person_removed_before_the_browser_asks_gets_no_session(node):
    node.pass_test()
    node.store.create_user("root", "a long enough password")
    node.link()
    started = node.start("signin")
    node.finish(started)
    node.store.remove_user("alice")

    assert node.post("handoff", handle=started["handle"])[0] == 400


def test_switching_off_refuses_a_sign_in_under_way(node):
    node.pass_test()
    node.link()
    started = node.start("signin")
    node.state.set_state("mode", "off")

    assert node.finish(started)["reason"] == "off"


@pytest.mark.parametrize(
    ("claims", "reason"),
    [
        ({"iss": ISSUER + "/"}, "wrong-issuer"),
        ({"aud": "another-client"}, "wrong-audience"),
        ({"aud": [CLIENT_ID, "another-client"]}, "wrong-audience"),
        ({"azp": "another-client"}, "wrong-authorized-party"),
        ({"sub": None}, "no-subject"),
        ({"sub": ""}, "no-subject"),
        ({"sub": "x" * 256}, "no-subject"),
        ({"nonce": "another"}, "wrong-nonce"),
        ({"nonce": None}, "wrong-nonce"),
        ({"exp": None}, "no-exp"),
        ({"exp": True}, "no-exp"),
        ({"iat": None}, "no-iat"),
        ({"exp": float("nan")}, "no-exp"),
        ({"exp": float("inf")}, "no-exp"),
        ({"iat": float("nan")}, "no-iat"),
        ({"nbf": float("nan")}, "no-nbf"),
    ],
)
def test_wrong_claims_are_refused(node, claims, reason):
    node.pass_test()
    node.link()
    node.provider.claim_changes = claims

    assert node.finish(node.start("signin"))["reason"] == reason


@pytest.mark.parametrize(
    ("name", "offset", "reason"),
    [
        ("exp", -59, "ok"),
        ("exp", -60, "expired"),
        ("iat", 60, "ok"),
        ("iat", 61, "not-yet-valid"),
        ("nbf", 60, "ok"),
        ("nbf", 61, "not-yet-valid"),
    ],
)
def test_the_clock_tolerance_is_sixty_seconds(node, name, offset, reason):
    node.pass_test()
    node.link()
    node.provider.claim_changes = {name: int(node.clock()) + offset}

    assert node.finish(node.start("signin"))["reason"] == reason


@pytest.mark.parametrize(
    "header",
    [{"alg": "none"}, {"alg": "HS256"}, {"crit": ["x"]}, {"kid": "unpublished"}, {"kid": 7}],
)
def test_only_an_rs256_signature_by_a_published_key_counts(node, header):
    node.pass_test()
    node.link()
    node.provider.header_changes = header

    assert node.finish(node.start("signin"))["reason"] == "signature"


def test_a_signature_by_another_key_and_a_key_location_in_the_token_are_refused(node):
    node.pass_test()
    node.link()
    published = dict(node.provider.published)
    node.provider.rotate(publish=False)
    node.provider.header_changes = {"kid": "first", "jku": "https://evil.test/keys"}

    assert node.finish(node.start("signin"))["reason"] == "signature"
    assert node.provider.published == published
    assert not any("evil.test" in url for _method, url in node.provider.calls)


def test_key_rollover_is_followed_by_one_bounded_refetch(node):
    node.pass_test()
    node.link()

    def certs():
        return sum(url.endswith("/certs") for _m, url in node.provider.calls)

    node.provider.rotate()
    fetched = certs()

    node.clock.now += 61
    assert node.finish(node.start("signin"))["ok"]
    assert certs() == fetched + 1

    node.provider.rotate()
    assert node.finish(node.start("signin"))["reason"] == "signature"
    assert certs() == fetched + 1
    node.clock.now += 61
    assert node.finish(node.start("signin"))["ok"]
    assert certs() == fetched + 2


def test_a_replayed_callback_and_a_reused_code_are_refused(node):
    node.pass_test()
    node.link()
    started = node.start("signin")
    query = node.provider.authorize(started["authorization_url"])
    first = node.post("callback", handle=started["handle"], **query)[1]

    assert first["ok"]
    assert node.post("callback", handle=started["handle"], **query)[1]["reason"] == "unknown-state"
    again = node.start("signin")
    node.provider.authorize(again["authorization_url"])
    state = dict(urllib.parse.parse_qsl(urllib.parse.urlsplit(again["authorization_url"]).query))
    answer = node.post(
        "callback", handle=again["handle"], code=query["code"], state=state["state"]
    )[1]
    assert answer["reason"] == "invalid_grant"


@pytest.mark.parametrize(
    ("changes", "reason"),
    [
        ({"state": "made-up"}, "unknown-state"),
        ({"state": ""}, "unknown-state"),
        ({"code": ""}, "no-code"),
        ({"code": "made-up"}, "invalid_grant"),
        ({"error": "access_denied"}, "cancelled"),
        ({"error": "server_error"}, "provider-error"),
        ({"iss": "https://other.test"}, "wrong-issuer"),
    ],
)
def test_the_callback_refuses(node, changes, reason):
    node.pass_test()
    node.link()

    assert node.finish(node.start("signin"), **changes)["reason"] == reason


def test_another_browser_spends_the_transaction(node):
    node.pass_test()
    node.link()
    started = node.start("signin")
    query = node.provider.authorize(started["authorization_url"])

    assert node.post("callback", handle="other", **query)[1]["reason"] == "wrong-browser"
    assert node.post("callback", handle=started["handle"], **query)[1]["reason"] == "unknown-state"


def test_a_verifier_the_provider_does_not_expect_is_refused(node):
    node.pass_test()
    node.link()
    started = node.start("signin")
    node.store.db.execute("UPDATE enterprise_transactions SET verifier = 'another'")
    node.store.db.commit()

    assert node.finish(started)["reason"] == "invalid_grant"


def test_the_redirect_uri_must_be_the_one_the_code_was_asked_with(node):
    node.pass_test()
    node.link()
    started = node.start("signin")
    query = node.provider.authorize(started["authorization_url"])
    node.provider.codes[query["code"]]["redirect_uri"] = CALLBACK + "x"

    answer = node.post("callback", handle=started["handle"], **query)[1]

    assert answer["reason"] == "invalid_grant"


def test_a_transaction_lives_five_minutes_and_survives_a_restart(node):
    node.pass_test()
    node.link()
    kept = node.start("signin")
    node.restart()
    assert node.finish(kept)["ok"]
    node.restart()
    late = node.start("signin")
    node.clock.now += 301

    assert node.finish(late)["reason"] == "unknown-state"


@pytest.mark.parametrize("failing", ["token", "certs"])
def test_a_provider_outage_refuses_and_opens_nothing(node, failing):
    node.pass_test()
    node.link()
    node.flow.provider.cache.clear()
    node.provider.fail = failing

    assert node.finish(node.start("signin"))["reason"] == "provider-unreachable"
    assert node.store.db.execute("SELECT COUNT(*) FROM tokens").fetchone()[0] == 0


def test_the_real_limiter_counts_each_start_once_and_says_when_to_retry(node):
    node.oauth.limiter.clock = node.clock
    node.pass_test()
    node.clock.now += 61
    asked = (
        ("start", {"purpose": "signin"}),
        ("start", {"purpose": "link"}),
        ("first", {"handle": "none"}),
    )

    def post(step, fields, peer="192.0.2.7"):
        headers = {"content-type": "application/json", "x-ragon-peer": peer}
        body = json.dumps(fields).encode()
        return node.oauth.handle("POST", f"/internal/enterprise/{step}", headers, body)

    admitted = [post(step, fields)[0] for step, fields in asked * 10]
    assert 429 not in admitted
    for step, fields in asked:
        status, headers, answer = post(step, fields)
        assert (status, answer["error"]) == (429, "rate-limited")
        assert headers["Retry-After"] == str(answer["retry_after"])
        assert 0 < answer["retry_after"] <= 60
    status, headers, other = post("start", {"purpose": "signin"}, peer="192.0.2.8")
    assert status == 200
    refused = node.finish(other)
    assert refused["reason"] == "rate-limited"
    assert 0 < refused["retry_after"] <= 60
    node.link()
    node.clock.now += 61
    assert node.finish(other)["ok"], "a limited callback consumed nothing"


def test_another_point_has_its_own_budget_and_does_not_use_up_the_starts(node):
    rate = node.flow.limiter

    polled = [rate.admit("enterprise-home-take", "192.0.2.7") for _ in range(31)]
    assert polled[:30] == [0] * 30
    assert polled[30] > 0
    assert rate.admit("enterprise-start", "192.0.2.7") == 0


def test_the_limiter_is_asked_first_at_start_and_callback(node):
    node.pass_test()
    started = node.start("signin")
    asked = []

    class Refusing(EnterpriseLimiter):
        def admit(self, point, source):
            asked.append((point, source))
            return 30

    node.flow.limiter = Refusing()
    node.provider.calls.clear()

    assert node.post("start", purpose="signin")[0] == 429
    assert node.finish(started)["reason"] == "rate-limited"
    assert asked == [("enterprise-start", "192.0.2.7"), ("enterprise-callback", "192.0.2.7")]
    assert node.provider.calls == []
    node.flow.limiter = EnterpriseLimiter()
    node.link()
    assert node.finish(started)["ok"], "a limited callback consumed nothing"


@pytest.mark.parametrize(
    "change",
    [
        {"issuer": ISSUER + "/"},
        {"token_endpoint": "http://idp.test/token"},
        {"jwks_uri": "https://user@idp.test/certs"},
        {"userinfo_endpoint": "https://idp.test/userinfo#x"},
        {"authorization_endpoint": None},
        {"code_challenge_methods_supported": ["plain"]},
        {"token_endpoint_auth_methods_supported": ["none"]},
    ],
)
def test_a_bad_discovery_document_is_refused(node, change):
    node.provider.discovery_changes = change

    with pytest.raises(EnterpriseError):
        node.flow.provider.discover(ISSUER, "")


@pytest.mark.parametrize(
    "url",
    [
        "http://idp.test",
        "https://",
        "https://user:pw@idp.test",
        "https://idp.test/#frag",
        "https://idp.test/?q=1",
        "https://*.idp.test",
        "https://idp.test/a b",
        "https://idp.test:port",
    ],
)
def test_an_issuer_must_be_an_exact_https_url(url):
    with pytest.raises(EnterpriseError):
        EnterpriseProvider.check_url(url, "issuer")


def test_no_secret_reaches_a_log_the_journal_an_answer_an_export_or_the_store(node, capsys):
    node.pass_test()
    user = node.link()
    started = node.start("signin")
    query = node.provider.authorize(started["authorization_url"])
    node.post("callback", handle=started["handle"], **query)
    AccountsEnterpriseAdmin.do_show(argparse.Namespace(), node.state)
    exported = node.store.export_json()
    node.provider.client_secret = "rotated"
    failed = node.finish(node.start("signin"))
    assert failed["reason"] == "invalid_client"

    outputs = "\n".join([*node.audit, *node.logs, *node.answers, capsys.readouterr().out, exported])
    verifiers = [
        row[0] for row in node.store.db.execute("SELECT verifier FROM enterprise_transactions")
    ]
    canaries = [node.secret, query["code"], *node.provider.refresh_tokens]
    # The handle is in `start`'s answer on purpose (it becomes the cookie), nowhere else.
    assert started["handle"] not in "\n".join([*node.audit, *node.logs, exported])
    for canary in [*canaries, *verifiers]:
        assert canary not in outputs
    at_rest = b"".join(
        path.read_bytes() for path in node.path.parent.iterdir() if path.suffix != ".key"
    )
    for canary in [node.secret, *node.provider.refresh_tokens]:
        assert canary.encode() not in at_rest
    key = node.path.parent / "enterprise-secret.key"
    if os.name == "nt":
        from dreamference.node.service_key import is_private_path

        assert is_private_path(key)
    else:
        assert key.stat().st_mode & 0o777 == 0o600
    assert user["username"] in exported


def test_a_sealed_secret_cannot_be_moved_to_another_purpose(node):
    sealed = node.state.box.seal("value", "refresh:a:b")

    assert node.state.box.open(sealed, "refresh:a:b") == "value"
    with pytest.raises(EnterpriseError):
        node.state.box.open(sealed, "client-secret")


def parse(*words):
    parser = argparse.ArgumentParser()
    subs = parser.add_subparsers(dest="node_command")
    AccountsEnterpriseAdmin.add_parser(subs)
    return parser.parse_args(["sso", *words])


def test_the_commands_configure_test_and_switch_on(tmp_path, monkeypatch, capsys):
    node = Node(tmp_path / "accounts.db")
    node.store.db.execute("DELETE FROM enterprise_config")
    node.store.db.commit()
    store = node.store
    store.create_user("root", "a password")

    def run(*words):
        return AccountsEnterpriseAdmin.run(parse(*words), store)

    monkeypatch.setattr(
        "dreamference.accounts.accounts_enterprise_admin.EnterpriseHttp.__call__",
        lambda _self, *args: node.provider(*args),
    )
    monkeypatch.setattr("sys.stdin", io.StringIO(node.secret + "\n"))

    assert run("mode", "optional", "--admin", "root") == 1
    monkeypatch.setattr("sys.stdin", io.StringIO(node.secret + "\n"))
    assert run("approve") == 1
    assert run("test") == 1
    assert run("set", "--issuer", "http://idp.test") == 1
    assert run("set", "--web-origin", WEB + "/path") == 1
    assert run("set", "--issuer", ISSUER, "--client-id", CLIENT_ID, "--web-origin", WEB) == 0
    assert run("secret") == 0
    assert run("endpoints") == 0
    assert run("test") == 1
    assert run("approve") == 0

    def browser(_seconds):
        link = capsys.readouterr().out.split("#")[1].split()[0]
        status, started = node.post("start", purpose="test", ticket=link)
        assert status == 200, started
        node.finish(started)

    # Only this module's clock: patching `time.sleep` itself also answers background threads.
    monkeypatch.setattr(
        "dreamference.accounts.accounts_enterprise_admin.time",
        SimpleNamespace(monotonic=time.monotonic, sleep=browser),
    )
    node.state.clock = time.time
    node.clock.now = node.state.clock()
    assert run("test") == 0
    monkeypatch.setattr("sys.stdin", io.StringIO("a password\n"))
    assert run("mode", "optional", "--admin", "root") == 0
    assert run("show") == 0
    shown = capsys.readouterr().out

    assert node.state.mode() == "optional"
    assert "client secret: configured" in shown
    assert CALLBACK in shown
    assert node.secret not in shown
    assert any(
        "user=root event=oidc-enforcement client=cli result=mode-optional-from-off-rev-1" in line
        for line in node.audit
    )


def test_the_secret_is_never_an_argument():
    with pytest.raises(SystemExit):
        parse("secret", "hunter2")
    assert AccountsEnterpriseAdmin.run(parse()) == 2


def test_a_ca_file_must_be_a_certificate(node, tmp_path):
    bad = tmp_path / "ca.pem"
    bad.write_text("not a certificate", encoding="utf-8")

    assert AccountsEnterpriseAdmin.run(parse("ca", str(bad)), node.store) == 1
    assert AccountsEnterpriseAdmin.run(parse("ca"), node.store) == 1
    assert AccountsEnterpriseAdmin.run(parse("ca", "--clear"), node.store) == 0
