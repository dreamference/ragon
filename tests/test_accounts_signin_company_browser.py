"""The company (enterprise) sign-in of the shipped /signin page, driven in a real browser.

Fake-tests audit row 91 (browser sign-in, first account and linking). The candidate `ragon web
serve` fronts a real accounts service (Python, real store) whose company provider is the in-process
fake of the enterprise suites; the browser clicks the company button, is sent to the provider's
authorization address (answered by a stub that returns it to the web callback with a real code),
picks a name on the first-account form and ends signed in. Every outcome is read from the service.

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
from test_accounts_enterprise_links import Primary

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


@pytest.fixture
def company(tmp_path):
    assert GATE, (
        "RAGON_E2E_REQUIRE=1 but RAGON_E2E_RAGON / RAGON_E2E_PLAYWRIGHT_DIR / node are not usable"
    )
    node = Primary(tmp_path / "accounts.db")
    service = AccountsService.server(node.oauth, port=0)
    threading.Thread(target=service.serve_forever, daemon=True).start()
    base = f"http://127.0.0.1:{_free_port()}"
    # The page must be the configured web origin, else it is a per-account home (a different flow).
    node.state.edit(
        web_origin=base, endpoints=node.flow.provider.discover(ISSUER, ""), approved=True
    )
    node.pass_test()
    seen = []

    class Idp(BaseHTTPRequestHandler):
        def log_message(self, *args):
            """Quiet."""

        def do_GET(self):
            seen.append(self.path)
            query = node.provider.authorize(ISSUER + self.path)  # a signed-in person, a real code
            self.send_response(302)
            self.send_header(
                "Location", base + "/auth/enterprise/callback?" + urllib.parse.urlencode(query)
            )
            self.end_headers()

    idp = ThreadingHTTPServer(("127.0.0.1", 0), Idp)
    threading.Thread(target=idp.serve_forever, daemon=True).start()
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
        "base": base,
        "idp": f"http://127.0.0.1:{idp.server_address[1]}",
        "seen": seen,
    }
    web.terminate()
    web.wait(timeout=20)
    idp.shutdown()
    service.shutdown()


def drive(stack, name="dana"):
    env = dict(
        os.environ,
        BASE=stack["base"],
        IDP_ISSUER=ISSUER,
        IDP_STUB=stack["idp"],
        FIRST_NAME=name,
        NODE_PATH=str(Path(PLAYWRIGHT_DIR) / "node_modules"),
    )
    done = subprocess.run(
        [NODE, str(DRIVER), "company"], env=env, capture_output=True, text=True, timeout=120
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
