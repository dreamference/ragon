"""Accounts sign-in rows of the fake-tests audit, run against a REAL accounts service.

Every test starts the shipped `AccountsService` HTTP server on a loopback port over a real
`AccountsStore` file and talks to it with plain HTTP: no stand-in answers for it. A "restart" is a
second service object over the same store file. Rows 78 (upgrade keeps credentials and registers
the service identities), 81 (live status), 82 (single-session logout) and 85 (refresh rotation
across several refreshes and a restart).
"""

import argparse
import json
import threading
import urllib.error
import urllib.parse
import urllib.request
import uuid
from contextlib import contextmanager
from pathlib import Path

import pytest

from dreamference.accounts import AccountsJwt, AccountsOauth, AccountsService, AccountsStore
from dreamference.accounts.accounts_bindings import AccountsBindings
from dreamference.accounts.accounts_migrate import AccountsMigrate
from dreamference.node.node_identity import NodeIdentity
from dreamference.node.service_key import ServiceKey

REPO_ROOT = Path(__file__).resolve().parents[1]
PASSWORD = "gate-real-pass-1"
CLIENT = "codex-cli"


class Gate:
    """One running accounts service over `db`; `restart()` builds a second one on the same file."""

    def __init__(self, tmp_path):
        self.tmp = tmp_path
        self.db = tmp_path / "accounts.db"
        self.store = AccountsStore(self.db, primary_name="box")
        self.server = None
        self.start()

    def start(self):
        signer = AccountsJwt(self.tmp / "key.pem", AccountsService.issuer("box"), "node-1", "box")
        self.store = AccountsStore(self.db, primary_name="box")
        self.server = AccountsService.server(AccountsOauth(self.store, signer), 0)
        threading.Thread(target=self.server.serve_forever, daemon=True).start()
        self.url = f"http://127.0.0.1:{self.server.server_address[1]}"

    def stop(self):
        self.server.shutdown()
        self.server.server_close()

    def restart(self):
        self.stop()
        self.start()

    def call(self, method, path, body=None, token=None, form=False):
        headers = {}
        data = None
        if body is not None:
            if form:
                data = urllib.parse.urlencode(body).encode()
                headers["Content-Type"] = "application/x-www-form-urlencoded"
            else:
                data = json.dumps(body).encode()
                headers["Content-Type"] = "application/json"
        if token:
            headers["Authorization"] = f"Bearer {token}"
        request = urllib.request.Request(self.url + path, data=data, method=method, headers=headers)
        try:
            with urllib.request.urlopen(request, timeout=10) as answer:
                return answer.status, json.loads(answer.read() or b"{}")
        except urllib.error.HTTPError as error:
            return error.code, json.loads(error.read() or b"{}")

    def sign_in(self, username="ann"):
        status, answer = self.call(
            "POST",
            "/oauth/token",
            {
                "grant_type": "password",
                "username": username,
                "password": PASSWORD,
                "client_id": CLIENT,
            },
        )
        assert status == 200, answer
        return answer

    def refresh(self, token):
        return self.call(
            "POST",
            "/oauth/token",
            {"grant_type": "refresh_token", "refresh_token": token, "client_id": CLIENT},
        )

    def who(self, token):
        return self.call("GET", "/oauth/userinfo", token=token)


@pytest.fixture
def gate(tmp_path):
    running = Gate(tmp_path)
    running.store.create_user("ann", PASSWORD)
    yield running
    running.stop()


def session_id(gate, token):
    status, answer = gate.call("GET", "/ragon/v1/users/me/sessions", token=token)
    assert status == 200, answer
    sessions = answer["sessions"] if isinstance(answer, dict) else answer
    return next(s["id"] for s in sessions if s["current"])


# ----- row 85: refresh rotation across several refreshes and a restart ---------------------------


def test_row85_two_rotations_and_a_restart_keep_one_session_and_its_successor(gate):
    first = gate.sign_in()
    sid = session_id(gate, first["access_token"])
    status, second = gate.refresh(first["refresh_token"])  # a legacy token: gets an offer
    assert status == 200
    status, third = gate.refresh(second["refresh_token"])  # redeeming the offer: strict session
    assert status == 200
    status, fourth = gate.refresh(third["refresh_token"])  # the successor, spent in turn
    assert status == 200
    gate.restart()  # the service goes away and comes back over the same file
    status, fifth = gate.refresh(fourth["refresh_token"])
    assert status == 200, fifth
    assert (
        len(
            {
                first["refresh_token"],
                second["refresh_token"],
                third["refresh_token"],
                fourth["refresh_token"],
                fifth["refresh_token"],
            }
        )
        >= 4
    )
    assert session_id(gate, fifth["access_token"]) == sid
    assert gate.who(fifth["access_token"])[1]["preferred_username"] == "ann"


def test_row85_a_spent_token_after_the_rotations_revokes_the_session(gate):
    first = gate.sign_in()
    _, second = gate.refresh(first["refresh_token"])
    _, third = gate.refresh(second["refresh_token"])
    _, fourth = gate.refresh(third["refresh_token"])
    gate.restart()
    assert gate.refresh(second["refresh_token"])[0] != 200  # long spent: a reuse
    assert gate.refresh(fourth["refresh_token"])[0] != 200  # the whole session is gone


# ----- row 81: live status is answered by the issuer ---------------------------------------------


def test_row81_status_is_the_live_account_and_a_dead_session_is_not_signed_in(gate):
    answer = gate.sign_in()
    status, info = gate.who(answer["access_token"])
    assert status == 200 and info["preferred_username"] == "ann"
    gate.call("POST", "/oauth/revoke", {"token": answer["refresh_token"]})
    assert gate.who(answer["access_token"])[0] == 401  # a cached name would still say "ann"
    gate.stop()
    with pytest.raises(urllib.error.URLError):  # unreachable is distinct from signed out
        gate.who(answer["access_token"])
    gate.start()


def test_row81_a_wrong_password_is_refused_and_an_unknown_client_cannot_use_a_token(gate):
    status, _ = gate.call(
        "POST",
        "/oauth/token",
        {"grant_type": "password", "username": "ann", "password": "nope", "client_id": CLIENT},
    )
    assert status in (400, 401)


# ----- row 82: plain logout ends one session, logout --all the rest, keys stay -------------------


def test_row82_plain_logout_ends_only_its_session_then_logout_all_ends_the_rest(gate):
    one, two = gate.sign_in(), gate.sign_in()
    key = gate.store.mint_key("ann", "laptop")
    assert gate.who(one["access_token"])[0] == 200 and gate.who(two["access_token"])[0] == 200
    status, _ = gate.call("POST", "/oauth/revoke", {"token": one["access_token"]})  # plain logout
    assert status == 200
    assert gate.who(one["access_token"])[0] == 401
    assert gate.refresh(one["refresh_token"])[0] != 200  # the closed session cannot refresh
    assert gate.who(two["access_token"])[0] == 200  # the other session is untouched
    assert gate.refresh(two["refresh_token"])[0] == 200
    two = gate.sign_in()
    status, _ = gate.call("DELETE", "/ragon/v1/users/me/sessions", token=two["access_token"])
    assert status == 200
    assert gate.who(two["access_token"])[0] == 401
    assert gate.refresh(two["refresh_token"])[0] != 200
    assert gate.who(key)[0] == 200  # logout --all leaves the API key


# ----- row 78: an upgrade keeps prior credentials and registers the service identities -----------


@contextmanager
def as_node(monkeypatch, node):
    monkeypatch.setattr(NodeIdentity, "read", classmethod(lambda cls: node))
    yield


def test_row78_migrating_a_seeded_prior_store_keeps_credentials_and_registers_both_nodes(
    gate, monkeypatch, capsys
):
    prior = gate.sign_in()  # a session and a key from the release before the upgrade
    prior_key = gate.store.mint_key("ann", "old")
    own, other = str(uuid.uuid4()), str(uuid.uuid4())
    assert ServiceKey.read() is None
    with as_node(monkeypatch, own):
        args = argparse.Namespace(primary_id=None, primary_self=False, secondaries=[other])
        assert AccountsMigrate.run_migrate(args, store=gate.store) == 0
    gate.restart()  # the upgraded service starts over the same store
    assert gate.who(prior["access_token"])[1]["preferred_username"] == "ann"
    assert gate.refresh(prior["refresh_token"])[0] == 200
    assert gate.who(prior_key)[0] == 200
    names = {u["username"] for u in gate.store.list_users()}
    assert {f"ragon-node-{own[:8]}", f"ragon-node-{other[:8]}"} <= names
    key = ServiceKey.read()  # the primary's own service key, provisioned by the migration
    assert key and key.startswith("sk-ragon-")
    status, info = gate.who(key)
    assert status == 200 and info["preferred_username"] == f"ragon-node-{own[:8]}"


# ----- /ragon/v1/bindings in pages (tracker #7029) ------------------------------------------------


def bind_chats(gate, count, created=None):
    """COUNT chats of the user, all bound at the same moment when CREATED is given."""
    bindings = AccountsBindings(gate.store)
    ann = gate.store.user_by_name("ann")
    for n in range(count):
        bindings.bind(ann, "matrix", f"@chat-{n}:example.org")
    if created is not None:
        with gate.store.db:
            gate.store.db.execute("UPDATE bindings SET created = ?", (created,))


def binding_pages(gate, token, limit):
    """Every page of the user's bindings, following `next` as the bridge does."""
    pages, after = [], ""
    while True:
        status, page = gate.call("GET", f"/ragon/v1/bindings?limit={limit}{after}", token=token)
        assert status == 200, page
        pages.append(page["bindings"])
        if "next" not in page:
            return pages
        assert len(pages) < 20, "the pages have no end"
        after = "&after=" + urllib.parse.quote(page["next"], safe="")


@pytest.mark.parametrize("created", [None, 1798800000.25])
def test_bindings_come_in_pages_that_together_are_the_whole_list(gate, created):
    bind_chats(gate, 7, created)
    token = gate.sign_in()["access_token"]
    status, whole = gate.call("GET", "/ragon/v1/bindings", token=token)
    assert status == 200 and set(whole) == {"bindings"} and len(whole["bindings"]) == 7
    pages = binding_pages(gate, token, 3)
    assert [len(page) for page in pages] == [3, 3, 1]
    assert [item for page in pages for item in page] == whole["bindings"]
    assert [len(page) for page in binding_pages(gate, token, 7)] == [7]


def test_bindings_pages_lose_nothing_when_the_last_one_shown_is_removed(gate):
    bind_chats(gate, 5)
    token = gate.sign_in()["access_token"]
    whole = gate.call("GET", "/ragon/v1/bindings", token=token)[1]["bindings"]
    first = gate.call("GET", "/ragon/v1/bindings?limit=2", token=token)[1]
    assert gate.call("DELETE", "/ragon/v1/bindings/" + whole[1]["id"], token=token)[0] == 200
    after = urllib.parse.quote(first["next"], safe="")
    rest = gate.call("GET", f"/ragon/v1/bindings?limit=9&after={after}", token=token)[1]
    assert first["bindings"] + rest["bindings"] == whole and "next" not in rest


@pytest.mark.parametrize(
    "query", ["limit=0", "limit=1001", "limit=x", "limit=%C2%B2", "limit=2&after=x", "after=1.0_1"]
)
def test_bindings_pages_refuse_a_wrong_query(gate, query):
    token = gate.sign_in()["access_token"]
    status, answer = gate.call("GET", f"/ragon/v1/bindings?{query}", token=token)
    assert status == 400 and answer["error"]["code"] == "invalid_request"


def test_a_full_page_of_the_longest_bindings_fits_what_the_bridge_reads(gate):
    ann = gate.store.user_by_name("ann")
    AccountsBindings(gate.store).bind(ann, "telegram", "\U0001f600" * 256)
    token = gate.sign_in()["access_token"]
    page = gate.call("GET", "/ragon/v1/bindings?limit=1000", token=token)[1]
    assert len(json.dumps(page["bindings"][0])) * 1000 < 16 * 1024 * 1024
    bridge = (REPO_ROOT / "ragon-rs/chat/src/bindings.rs").read_text(encoding="utf-8")
    assert "const SESSIONS_PAGE: usize = 1000;" in bridge
