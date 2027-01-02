"""The company sign-in of a secondary home (audit row 92).

The page shows a code and the main server's
link, then polls the home-only session route until the approved session arrives. A poll of the
primary-only /auth/enterprise/session (a home never holds that session) would leave the person with a
code and no sign-in. Runs the shipped login.js in a bare node sandbox (tests/login_home_driver.js).

Scope: this file guards the page's client flow only. The driver supplies the device code and the tokens, so
it does not prove the packaged desktop, the provider approval or the identity the live app-server reports.
Where each part is proved:
- the server side of the handoff (code and cookie, the session taken once, the wrong-account refusal) by the
  Rust tests in ragon-rs/web/tests/enterprise.rs, which CI runs; the last test here pins that they exist and
  that the server checks the identity (verify_served) before it hands tokens to a home;
- a company-only login from the packaged desktop on a secondary, through the real provider, then the secondary's
  app-server session route (POST /api/auth/session, registered in server.rs) reporting the expected identity:
  a kit smoke on a secondary box with a company-only account. It needs a real provider and an installed
  desktop, so it has not run; it waits for a GO and is the open part of row 92.
"""

import json
import shutil
import subprocess
from pathlib import Path

import pytest

ROOT = Path(__file__).resolve().parent.parent
LOGIN = ROOT / "ragon-rs" / "web" / "static" / "login.js"
DRIVER = ROOT / "tests" / "login_home_driver.js"
HOME_POLL = '"/auth/enterprise/home/session"'
PRIMARY_POLL = '"/auth/enterprise/session"'

pytestmark = pytest.mark.skipif(shutil.which("node") is None, reason="node is not installed")


def run(script: Path, flavour: str) -> dict:
    out = subprocess.run(
        [str(Path(shutil.which("node")).resolve()), str(DRIVER), str(script), flavour],
        capture_output=True,
        text=True,
        timeout=60,
    )
    assert out.returncode == 0, out.stderr
    return json.loads(out.stdout.strip().splitlines()[-1])


def test_a_home_shows_the_code_and_link_then_polls_the_home_route_until_signed_in():
    seen = run(LOGIN, "home")
    assert seen["calls"][:2] == ["GET /auth/enterprise/mode", "POST /auth/enterprise/home/start"]
    assert "ABCD-1234" in seen["after"]["code"] and not seen["after"]["boxHidden"]
    assert seen["after"]["open"] == "https://main.example/device?user_code=ABCD-1234"
    assert (
        seen["calls"].count("POST /auth/enterprise/home/session") == 2
    )  # pending, then the session
    assert "POST /auth/enterprise/session" not in seen["calls"]  # the primary-only handoff
    assert seen["signedIn"] and seen["boxHiddenEnd"]


def test_the_same_page_fails_against_the_fault_of_polling_the_primary_only_route(tmp_path):
    assert LOGIN.read_text().count(HOME_POLL) == 1
    faulty = tmp_path / "login.js"
    faulty.write_text(LOGIN.read_text().replace(HOME_POLL, PRIMARY_POLL))
    seen = run(faulty, "home")
    assert not seen[
        "signedIn"
    ]  # a home never holds the primary session: the code is shown and sign-in never finishes
    assert "POST /auth/enterprise/home/session" not in seen["calls"]


def test_a_page_that_is_not_a_home_goes_to_the_provider_and_never_starts_a_code():
    seen = run(LOGIN, "primary")
    assert "POST /auth/enterprise/start" in seen["calls"]
    assert not any("/home/" in c for c in seen["calls"])


ROUTES = ROOT / "ragon-rs" / "web" / "src" / "enterprise.rs"


def test_every_route_the_driver_answers_is_registered_by_the_server_with_the_same_method():
    """The driver's stand-in server must not drift from the real one.

    Each route it answers is a route the web
    crate registers, with the verb login.js uses (mode is a GET, the rest are POSTs).
    """
    rust = ROUTES.read_text()
    for path, verb in [
        ("/auth/enterprise/mode", "get"),
        ("/auth/enterprise/home/start", "post"),
        ("/auth/enterprise/home/session", "post"),
        ("/auth/enterprise/session", "post"),
        ("/auth/enterprise/start", "post"),
    ]:
        assert f'.route("{path}", {verb}(' in rust, path
        assert f'"{path}"' in DRIVER.read_text(), path


def test_the_server_side_identity_checks_the_scope_note_relies_on_exist():
    """The identity part of row 92 lives in the server.

    A home refuses tokens of an account it does not serve
    and a stranger's browser, and hands the session over once. Fails if that check or its Rust tests go away,
    or if the verb the scope note names for the identity route is not the registered one.
    """
    server = (ROOT / "ragon-rs" / "web" / "src" / "server.rs").read_text()
    assert '.route("/api/auth/session", post(' in server
    home = ROUTES.read_text()
    body = home[home.index("async fn home_session") :]
    body = body[: body.index("\nasync fn ", 10)] if "\nasync fn " in body[10:] else body
    assert "verify_served" in body and "wrong-account" in body
    rust_tests = (ROOT / "ragon-rs" / "web" / "tests" / "enterprise.rs").read_text()
    for name in (
        "a_home_gets_a_code_and_a_cookie_and_takes_its_session_once",
        "a_home_drops_the_tokens_of_an_account_it_does_not_serve",
    ):
        assert f"async fn {name}" in rust_tests, name


def test_empty_password_on_the_served_page_asks_for_replacement_with_the_served_page_marker():
    local = run(LOGIN, "node-empty")
    served = run(LOGIN, "served-empty")
    assert local["prompted"] and served["prompted"]
    assert local["grants"] == [False, False]
    assert served["grants"] == [True, True]


@pytest.mark.parametrize("flavour", ["remote-empty", "internet-empty"])
def test_empty_password_from_elsewhere_stays_in_the_page(flavour):
    page = LOGIN if flavour == "remote-empty" else LOGIN.with_name("public-signin.js")
    seen = run(page, flavour)
    assert seen["grants"] == []
    assert not seen["prompted"]
    assert "empty password" in seen["message"].lower()
