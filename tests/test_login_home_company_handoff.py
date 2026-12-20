"""The company sign-in of a secondary home (audit row 92): the page shows a code and the main server's
link, then polls the home-only session route until the approved session arrives. A poll of the
primary-only /auth/enterprise/session (a home never holds that session) would leave the person with a
code and no sign-in. Runs the shipped login.js in a bare node sandbox (tests/login_home_driver.js).

Scope: this guards the page's client flow only. The driver supplies the device code and the tokens, so it
does not prove the packaged desktop, the provider approval or the identity the live app-server reports on the
secondary. That proof is a kit smoke (company-only account, desktop on a secondary, provider approval in the
home browser, then GET /auth/enterprise/session on the secondary shows the expected identity); it is not
claimed here and stays open for a GO."""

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
    """The driver's stand-in server must not drift from the real one: each route it answers is a route the web
    crate registers, with the verb login.js uses (mode is a GET, the rest are POSTs)."""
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
