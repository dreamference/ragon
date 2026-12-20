"""Company sign-in in a real browser: a first account and a linking, through a real provider.

Fake-tests audit row 91. The page is the shipped `/signin` (its `signin.js`) of the candidate's own
`ragon web serve`; its company address and callback forward to the real accounts service (the Python
one, with its real store) that this test runs in-process. The provider is the real Keycloak of
tests/test_accounts_enterprise_keycloak.py in a throwaway container, serving TLS with a CA made for
the run. Chromium clicks "Sign in with company account", signs in at Keycloak, comes back to the
web callback and the page takes the session that waits for it; every outcome is then read from the
accounts store, not from the page.

Opt-in like the Keycloak suite (RAGON_KEYCLOAK_CONTAINER_TESTS=1, Docker, the pinned image) and gated
like tests/test_accounts_signin_browser.py (RAGON_E2E_RAGON, RAGON_E2E_PLAYWRIGHT_DIR,
RAGON_E2E_REQUIRE=1). The release gate runs it as the `keycloak-browser` suite of
scripts/release_check_suites.py.

To see the test fail on a faulty page, set RAGON_E2E_PAGE_FAULT to `no-redirect` (the shipped page
does not send the browser to the provider) or `no-handoff` (it asks for the waiting session at a wrong
address). The fault is made in the shipped `ragon-rs/web/static/login.js` itself: its flow line is
replaced, byte for byte and at the same length, in a private copy of the `ragon` binary that embeds
it, and the test serves that copy. A line that is not found exactly once in the source and in the
binary fails the run, so a changed page cannot silently test nothing.
"""

import json
import os
import secrets
import subprocess
import threading
import time
import urllib.error
import urllib.request
from pathlib import Path

import pytest

import tests.test_accounts_enterprise_keycloak as provider
from dreamference.accounts import AccountsService
from dreamference.accounts.accounts_enterprise_links import AccountsEnterpriseLinks
from tests.test_accounts_enterprise_keycloak import Configured, keycloak  # noqa: F401 - fixture
from tests.test_accounts_page_browser import (
    GATE,
    NODE,
    PLAYWRIGHT_DIR,
    RAGON,
    _free_port,
)
from tests.test_accounts_page_browser import pytestmark as browser_marks

pytestmark = [*browser_marks, pytest.mark.keycloak_container]

DRIVER = Path(__file__).with_name("enterprise_signin_driver.js")
SESSION_KEY = "ragon.session"
# The flow lines of the shipped page (ragon-rs/web/static/login.js) and what replaces each, of the same length.
LOGIN_JS = Path(__file__).resolve().parent.parent / "ragon-rs" / "web" / "static" / "login.js"
REDIRECT = "location.href = r.body.authorization_url;"
FAULTS = {
    "no-redirect": (REDIRECT, "void r.body.authorization_url;".ljust(len(REDIRECT))),
    "no-handoff": ('post("/auth/enterprise/session")', 'post("/auth/enterprise/sessiox")'),
}


class Secret(dict):
    """The browser's stored session: usable by the test, never printed in a failure."""

    def __repr__(self):
        return "<the browser's stored values, not shown>"


class Stack:
    """The accounts service and `ragon web serve` in front of a Keycloak-configured node."""

    def __init__(self, realm, tmp_path, monkeypatch):
        assert GATE, (
            "RAGON_E2E_REQUIRE=1 but RAGON_E2E_RAGON / RAGON_E2E_PLAYWRIGHT_DIR / node are not usable"
        )
        self.tmp = tmp_path
        self.port = _free_port()
        self.base = f"http://127.0.0.1:{self.port}"
        # The provider's client names the web address the browser comes back to.
        monkeypatch.setattr(provider, "CALLBACK", self.base + "/auth/enterprise/callback")
        self.node = Configured(realm, tmp_path, names=("assigned", "second"))
        realm.assign("second")
        self.node.state.edit(web_origin=self.base)
        self.store = self.node.store
        self.store.create_user("root", secrets.token_urlsafe(18))
        assert self.node.round_trip("test", "assigned")[0]["ok"]  # the settings pass their test
        self.node.state.set_state("mode", "optional")
        self.service = AccountsService.server(self.node.oauth, port=0)
        threading.Thread(target=self.service.serve_forever, daemon=True).start()
        home = tmp_path / "home"
        home.mkdir()
        env = dict(os.environ, HOME=str(home))
        accounts_port = str(self.service.server_address[1])
        self.web = subprocess.Popen(
            [self.faulty_binary(tmp_path), "web", "serve", "--port", str(self.port), "--accounts-port", accounts_port],
            env=env, stdout=subprocess.DEVNULL, stderr=subprocess.DEVNULL,
        )  # fmt: skip
        deadline = time.time() + 30
        while time.time() < deadline:
            try:
                urllib.request.urlopen(self.base + "/signin", timeout=2)
                break
            except urllib.error.HTTPError:
                break
            except OSError:
                time.sleep(0.3)

    @staticmethod
    def faulty_binary(tmp_path):
        """The binary to serve: the candidate itself, or a copy whose shipped page has the fault."""
        fault = os.environ.get("RAGON_E2E_PAGE_FAULT", "")
        if not fault:
            return RAGON
        old, new = (text.encode() for text in FAULTS[fault])
        assert len(old) == len(new)
        assert LOGIN_JS.read_bytes().count(old) == 1, f"{fault}: its line is not once in login.js"
        binary = Path(RAGON).read_bytes()
        assert binary.count(old) == 1, f"{fault}: its line is not once in the binary's page"
        copy = tmp_path / "ragon-faulty"
        copy.write_bytes(binary.replace(old, new))
        copy.chmod(0o755)
        return str(copy)

    def close(self):
        self.web.terminate()
        self.web.wait(timeout=20)
        self.service.shutdown()

    def drive(self, action, user, **extra):
        env = dict(
            os.environ,
            BASE=self.base,
            KEYCLOAK_USER=user,
            KEYCLOAK_PASSWORD=self.node.passwords[user],
            NODE_PATH=str(Path(PLAYWRIGHT_DIR) / "node_modules"),
            **extra,
        )
        done = subprocess.run(
            [NODE, str(DRIVER), action], env=env, capture_output=True, text=True, timeout=150
        )
        assert done.returncode == 0, done.stderr[-1500:]
        seen = json.loads(done.stdout.strip().splitlines()[-1])
        seen["storage"] = Secret(seen.get("storage", {}))
        assert not seen.get("stayed"), f"the page did not send the browser to the provider: {seen}"
        return seen

    def session_of(self, seen):
        """The session the page kept in the browser, verified by the accounts service's own key."""
        assert SESSION_KEY in seen["storage"], "the page stored no session"
        session = Secret(json.loads(seen["storage"][SESSION_KEY]))
        return session, Secret(self.node.signer.verify(session["access_token"]))


@pytest.fixture
def stack(keycloak, tmp_path, monkeypatch):  # noqa: F811
    made = Stack(keycloak, tmp_path, monkeypatch)
    yield made
    made.close()


def test_a_company_person_new_to_the_node_chooses_a_name_and_the_page_takes_the_session(stack):
    store = stack.store
    before = len(store.list_users())
    first = stack.drive("company", "second", NAME="dana")
    # Back from Keycloak the page asks for a name (first account), then finishes with the session.
    assert first["afterProvider"] == ["first"], first
    assert first["suggested"] and first["firstIntro"], first
    assert first["visible"] == ["done"], first
    session, claims = stack.session_of(first)
    named = claims["preferred_username"] == "dana"
    assert named, "the session is not dana's"
    valid = store.refresh_token_valid(session["refresh_token"])
    assert valid, "the refresh token of the new session is not valid"
    dana = store.user_by_name("dana")
    assert dana["role"] == "user" and store.password_state("dana", "") == "none"
    assert len(store.list_users()) == before + 1
    link = AccountsEnterpriseLinks(stack.node.state).link_for_user(dana["user_id"])
    assert link and link["iss"] == stack.node.keycloak.issuer, link
    # The link is real: a new browser signs in with the company alone and is dana again.
    again = stack.drive("company", "second")
    assert again["afterProvider"] == ["done"] and again["visible"] == ["done"], again
    same = stack.session_of(again)[1]["sub"] == dana["user_id"]
    assert same, "the new browser did not sign in as dana"
    assert len(store.list_users()) == before + 1  # no second account


def test_an_existing_account_is_linked_in_the_browser_and_then_signs_in_with_the_company(stack):
    node, store = stack.node, stack.store
    local = secrets.token_urlsafe(18)
    bob = store.create_user("bob", local)
    grant = {"grant_type": "password", "username": "bob", "password": local, "client_id": "ragon"}
    status, _, session = node.oauth.token(
        {"content-type": "application/json"}, json.dumps(grant).encode()
    )
    assert status == 200, f"the password grant answered {status}"
    session = Secret(session)
    assert AccountsEnterpriseLinks(node.state).link_for_user(bob["user_id"]) is None
    # The signed-in person's browser starts the link at the web (its cookie is what the callback
    # needs), signs in again at the provider, and the web callback says the link was made.
    linked = stack.drive("link", "assigned", BEARER=session["access_token"], LOCAL_PASSWORD=local)
    assert linked["started"]["status"] == 200, linked
    assert linked["heading"] == "Company account linked", linked
    link = AccountsEnterpriseLinks(node.state).link_for_user(bob["user_id"])
    assert link and link["iss"] == node.keycloak.issuer, link
    # Then the page: company sign-in with that provider account is bob, with no password typed.
    seen = stack.drive("company", "assigned")
    assert seen["afterProvider"] == ["done"] and seen["visible"] == ["done"], seen
    stored, claims = stack.session_of(seen)
    is_bob = claims["sub"] == bob["user_id"] and claims["preferred_username"] == "bob"
    assert is_bob, "the company session is not bob's"
    valid = store.refresh_token_valid(stored["refresh_token"])
    assert valid, "the refresh token of the company session is not valid"
    assert "POST /auth/enterprise/session 200" in seen["net"], "the page did not post the session"
    # Unlinking, by the person with their password (the real route, over the accounts service).
    request = urllib.request.Request(
        f"http://127.0.0.1:{stack.service.server_address[1]}/ragon/v1/users/me/sign-in-methods",
        data=json.dumps({"password": local}).encode(),
        headers={
            "Authorization": "Bearer " + stored["access_token"],
            "Content-Type": "application/json",
        },
        method="DELETE",
    )
    with urllib.request.urlopen(request, timeout=10) as answer:
        assert answer.status == 200 and json.loads(answer.read())["unlinked"] is True
    assert AccountsEnterpriseLinks(node.state).link_for_user(bob["user_id"]) is None
    still_valid = store.refresh_token_valid(stored["refresh_token"])
    assert not still_valid, "the refresh token is still valid after unlink"
    users = len(store.list_users())
    # The same provider sign-in no longer reaches bob: the page holds it as a new person and no
    # session is stored.
    after = stack.drive("company", "assigned")
    assert after["afterProvider"] == ["first"], after
    assert SESSION_KEY not in after["storage"], "a session was stored for an unlinked person"
    assert len(store.list_users()) == users
    assert store.user_by_name("bob")["user_id"] == bob["user_id"]
