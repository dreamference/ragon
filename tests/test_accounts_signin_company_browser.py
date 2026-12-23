"""The company (enterprise) sign-in of the shipped /signin page, driven in a real browser.

Fake-tests audit row 91 (browser sign-in, first account and linking). The candidate `ragon web
serve` fronts a real accounts service (Python, real store) whose company provider is the in-process
fake of the enterprise suites; the browser clicks the company button, is sent to the provider's
authorization address (answered by a stub that returns it to the web callback with a real code),
picks a name on the first-account form and ends signed in. Linking an existing account (the web
callback page) and unlinking are driven the same way. Every outcome is read from the service. The
provider here is the in-process fake; the run against a real Keycloak container stays the opt-in
tests/test_accounts_enterprise_keycloak.py (RAGON_KEYCLOAK_CONTAINER_TESTS=1).

Gated like tests/test_accounts_signin_browser.py (RAGON_E2E_RAGON, RAGON_E2E_PLAYWRIGHT_DIR,
RAGON_E2E_REQUIRE=1).
"""

import json
import os
import subprocess
import threading
import time
import urllib.error
import urllib.parse
import urllib.request
from http.server import BaseHTTPRequestHandler, ThreadingHTTPServer
from pathlib import Path

import pytest
from enterprise_fake_provider import ISSUER
from test_accounts_enterprise_links import METHODS, PASSWORD, Primary

from dreamference.accounts import AccountsService
from tests import test_accounts_page_browser as page_browser
from tests.test_accounts_page_browser import (
    GATE,
    NODE,
    PLAYWRIGHT_DIR,
    RAGON,
    _free_port,
)

# The shared gate: skips the file unless RAGON_E2E_RAGON, RAGON_E2E_PLAYWRIGHT_DIR and node are set.
pytestmark = page_browser.pytestmark

DRIVER = Path(__file__).with_name("signin_page_driver.js")


def provider_stub(node, base):
    """The provider's own page over HTTP, set as the authorization address of a node served at `base`.

    The page must be the configured web origin, else it is a per-account home (a different flow).
    """
    seen = []
    idp_port = _free_port()
    idp_url = f"http://127.0.0.1:{idp_port}"
    endpoints = dict(node.flow.provider.discover(ISSUER, ""))
    endpoints["authorization_endpoint"] = idp_url + "/realms/customer/auth"  # a real address
    node.state.edit(web_origin=base, endpoints=endpoints, approved=True)
    node.pass_test()

    class Idp(BaseHTTPRequestHandler):
        def log_message(self, *args):
            """Quiet."""

        def do_GET(self):
            seen.append(self.path)
            # the provider re-authenticates the person when asked for max_age=0 (a fresh login)
            asked = dict(urllib.parse.parse_qsl(urllib.parse.urlsplit(self.path).query))
            node.provider.claim_changes = (
                {"auth_time": int(node.clock())} if asked.get("max_age") == "0" else {}
            )
            query = node.provider.authorize(ISSUER + self.path)  # a signed-in person, a real code
            self.send_response(302)
            self.send_header(
                "Location", base + "/auth/enterprise/callback?" + urllib.parse.urlencode(query)
            )
            self.end_headers()

    idp = ThreadingHTTPServer(("127.0.0.1", idp_port), Idp)
    threading.Thread(target=idp.serve_forever, daemon=True).start()
    return idp, idp_url, seen


@pytest.fixture
def company(tmp_path):
    assert GATE, (
        "RAGON_E2E_REQUIRE=1 but RAGON_E2E_RAGON / RAGON_E2E_PLAYWRIGHT_DIR / node are not usable"
    )
    node = Primary(tmp_path / "accounts.db")
    service = AccountsService.server(node.oauth, port=0)
    threading.Thread(target=service.serve_forever, daemon=True).start()
    base = f"http://127.0.0.1:{_free_port()}"
    idp, idp_url, seen = provider_stub(node, base)
    home = tmp_path / "home"
    home.mkdir()
    accounts_port = service.server_address[1]
    env = dict(os.environ, HOME=str(home), RAGON_ACCOUNTS_URL=f"http://127.0.0.1:{accounts_port}")
    web = subprocess.Popen(
        [
            RAGON,
            "web",
            "serve",
            "--port",
            base.rsplit(":", 1)[1],
            "--accounts-port",
            str(accounts_port),
        ],
        env=env,
        stdout=subprocess.DEVNULL,
        stderr=subprocess.DEVNULL,
    )
    deadline = time.time() + 30
    while time.time() < deadline:
        try:
            urllib.request.urlopen(base + "/signin", timeout=2)
            break
        except urllib.error.HTTPError:
            break
        except OSError:
            time.sleep(0.3)
    yield {
        "node": node,
        "home": home,
        "base": base,
        "idp": idp_url,
        "seen": seen,
    }
    web.terminate()
    web.wait(timeout=20)
    idp.shutdown()
    service.shutdown()


def drive(stack, name="dana", action="company", **extra):
    env = dict(
        os.environ,
        **extra,
        BASE=stack["base"],
        IDP_ISSUER=ISSUER,
        IDP_STUB=stack["idp"],
        FIRST_NAME=name,
        NODE_PATH=str(Path(PLAYWRIGHT_DIR) / "node_modules"),
    )
    done = subprocess.run(
        [NODE, str(DRIVER), action], env=env, capture_output=True, text=True, timeout=120
    )
    assert done.returncode == 0, done.stderr[-1500:]
    return json.loads(done.stdout.strip().splitlines()[-1])


def test_the_company_button_sends_the_browser_to_the_provider_and_a_new_person_ends_signed_in(
    company,
):
    node = company["node"]
    first = drive(company)
    # the browser really went to the provider's authorization address, with the code flow
    assert company["seen"] and "response_type=code" in company["seen"][0]
    assert first["idp"].startswith("/realms/customer/auth?")
    # back from the provider the page asked for the first-account name, then signed the person in
    assert first["afterCompany"] == ["first"]
    assert first["visible"] == ["done"]
    session = json.loads(first["storage"]["ragon.session"])
    assert node.store.refresh_token_valid(session["refresh_token"])  # a real session at the service
    assert node.people() == ["dana", "root"]
    assert node.store.user_by_name("dana")["role"] == "user"


def test_a_returning_company_person_is_signed_in_without_a_new_account(company):
    node = company["node"]
    drive(company)
    again = drive(company, name="other")
    assert again["afterCompany"] == ["done"] and again["visible"] == ["done"]
    assert node.people() == ["dana", "root"]  # the same account, no second one


def test_linking_an_existing_account_makes_company_sign_in_land_on_it_and_unlinking_ends_that(
    company,
):
    node = company["node"]
    alice = node.store.create_user("alice", PASSWORD)
    local = node.session("alice")
    linked = drive(company, action="link", BEARER=local["access_token"], PASSWORD=PASSWORD)
    assert linked["started"] == 200 and linked.get("title") == "Company account linked", linked
    status, methods = node.call("GET", METHODS, local)
    assert status == 200 and "company" in json.dumps(methods).lower(), methods

    # a fresh browser sign-in with the company identity is that same account, not a new one
    back = drive(company, name="someone-else")
    assert back["afterCompany"] == ["done"] and back["visible"] == ["done"]
    session = json.loads(back["storage"]["ragon.session"])
    assert node.user_id(session) == alice["user_id"]
    assert node.people() == ["alice", "root"]

    # unlinking (with the password) ends it: the same company identity is new to the node again
    status, answer = node.call("DELETE", METHODS, local, password=PASSWORD)
    assert (status, answer["unlinked"]) == (200, True)
    again = drive(company, name="dana")
    assert again["afterCompany"] == ["first"]
    assert node.people() == ["alice", "dana", "root"]


def test_linking_with_a_wrong_password_is_refused_in_the_browser_and_links_nothing(company):
    node = company["node"]
    node.store.create_user("alice", PASSWORD)
    local = node.session("alice")
    refused = drive(
        company, action="link", BEARER=local["access_token"], PASSWORD="not-the-password-at-all"
    )
    assert refused["started"] == 403 and refused["error"] == "wrong-password", refused
    assert not company["seen"]  # the browser was never sent to the provider
    assert drive(company)["afterCompany"] == ["first"]  # nothing is linked: still a new person


# ----- the web page itself (tracker #1289) -----------------------------------------------------


def serve_account(stack, name):
    """The account whose web page this node serves (read at each request)."""
    folder = stack["home"] / ".ragon" / "web"
    folder.mkdir(parents=True, exist_ok=True)
    user = stack["node"].store.user_by_name(name)
    (folder / "served-account.json").write_text(
        json.dumps({"user_id": user["user_id"], "username": name})
    )
    return user["user_id"]


def test_a_person_with_only_the_company_account_opens_the_web_page_from_its_front_page(company):
    node = company["node"]
    node.first("dana")
    dana = serve_account(company, "dana")

    seen = drive(company, action="front")

    assert seen["locked"] == 401
    assert seen["opened"] == 200, seen["message"]
    session = json.loads(seen["storage"]["ragon.session"])
    assert node.user_id(session) == dana and session["device"] is True
    assert seen["storage"]["ragon.account.token"] == session["access_token"]
    # The same browser opens it again without signing in, and no longer once the session has ended.
    assert seen["again"] == 200
    assert len(seen["devices"]) == 1
    assert node.store.browser_account(seen["devices"][0]) == dana
    node.store.revoke_sessions(dana)
    assert node.store.browser_account(seen["devices"][0]) is None


def test_a_company_person_whose_web_page_this_is_not_stays_outside(company):
    node = company["node"]
    node.first("dana")
    serve_account(company, "root")

    seen = drive(company, action="front")

    assert "not the one this home serves" in seen["message"]
    assert seen["again"] == 401 and seen["devices"] == []
    assert "ragon.session" not in seen["storage"]


def test_a_new_company_identity_gets_an_account_but_no_web_page(company):
    node = company["node"]
    serve_account(company, "root")

    seen = drive(company, name="dana", action="front")

    assert node.people() == ["dana", "root"]
    assert seen["again"] == 401 and seen["devices"] == []
