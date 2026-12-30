"""Admin > Accounts > "Enterprise sign-in", driven in a real browser against real accounts (#1014, #757).

The web server is the candidate's own `ragon web serve`; the page's changes run this checkout's real
`ragon-admin` on the accounts store that a real accounts service answers from. Every outcome is read
from that store, from the reloaded page, and for the mode from the sign-in screen a visitor gets. The
provider is a small HTTPS server with a throwaway CA, whose discovery document `ragon-admin` really fetches.

Gated like tests/test_accounts_page_browser.py (RAGON_E2E_RAGON, RAGON_E2E_PLAYWRIGHT_DIR,
RAGON_E2E_REQUIRE=1).
"""

import json
import os
import shlex
import socket
import ssl
import subprocess
import sys
import threading
import time
import urllib.error
import urllib.request
from http.server import BaseHTTPRequestHandler, ThreadingHTTPServer
from pathlib import Path

import enterprise_fake_provider
import pytest
from enterprise_certificates import make_certificates
from test_accounts_enterprise_links import PASSWORD, Primary

from dreamference.accounts import AccountsService
from tests.test_accounts_page_browser import GATE, NODE, PLAYWRIGHT_DIR, RAGON
from tests.test_accounts_page_browser import pytestmark as browser_marks
from tests.test_accounts_signin_company_browser import provider_stub

pytestmark = [
    *browser_marks,
    pytest.mark.skipif(sys.platform == "win32", reason="its ragon-admin is a shell script"),
]

REPO = Path(__file__).resolve().parents[1]
DRIVER = Path(__file__).with_name("admin_signin_driver.js")
NODE_ID = "11111111-2222-4333-8444-555555555555"
NODE_NAME = "Primary"
ENDPOINTS = {
    "authorization_endpoint": "/auth",
    "token_endpoint": "/token",
    "userinfo_endpoint": "/userinfo",
    "jwks_uri": "/certs",
}


@pytest.fixture
def provider(tmp_path):
    """An HTTPS issuer that publishes its discovery document, and the CA that signed it."""
    ca, certificate, key = make_certificates(tmp_path, "localhost")

    class Discovery(BaseHTTPRequestHandler):
        def log_message(self, *args):
            """Quiet."""

        def do_GET(self):
            document = {
                "issuer": issuer,
                "code_challenge_methods_supported": ["S256"],
                **{name: issuer + path for name, path in ENDPOINTS.items()},
            }
            found = self.path == "/realms/new/.well-known/openid-configuration"
            body = json.dumps(document if found else {}).encode()
            self.send_response(200 if found else 404)
            self.send_header("Content-Type", "application/json")
            self.send_header("Content-Length", str(len(body)))
            self.end_headers()
            self.wfile.write(body)

    server = ThreadingHTTPServer(("127.0.0.1", 0), Discovery)
    issuer = f"https://localhost:{server.server_address[1]}/realms/new"
    context = ssl.SSLContext(ssl.PROTOCOL_TLS_SERVER)
    context.load_cert_chain(certificate, key)
    server.socket = context.wrap_socket(server.socket, server_side=True)
    threading.Thread(target=server.serve_forever, daemon=True).start()
    yield {"issuer": issuer, "ca": ca}
    server.shutdown()


def install_commands(home):
    """This checkout's real `ragon-admin` and the candidate's `ragon`, where a node keeps them."""
    admin = home / ".local" / "bin" / "ragon-admin"
    admin.write_text(
        "#!/bin/sh\n"
        f"PYTHONPATH={shlex.quote(str(REPO))} exec {shlex.quote(sys.executable)} "
        "-c 'from dreamference.cli import main; main()' \"$@\"\n"
    )
    admin.chmod(0o755)
    # `ragon-admin` asks the installed `ragon` for the air-gap level, and takes "on" when there is none to ask;
    # reading an issuer's endpoints is then refused.
    installed = home / ".local" / "share" / "dreamference" / "ragon" / "bin" / "ragon"
    installed.parent.mkdir(parents=True)
    installed.symlink_to(Path(RAGON).resolve())
    return admin


@pytest.fixture
def stack(claim, tmp_path):
    assert GATE, (
        "RAGON_E2E_REQUIRE=1 but RAGON_E2E_RAGON / RAGON_E2E_PLAYWRIGHT_DIR / node are not usable"
    )
    home = tmp_path / "home"
    accounts_dir = home / ".local" / "share" / "dreamference" / "accounts"
    config = home / ".config" / "dreamference"
    for folder in (accounts_dir, config, home / ".ragon" / "web", home / ".local" / "bin"):
        folder.mkdir(parents=True)
    # Company sign-in is Optional with a tested provider, and dana has a company link.
    node = Primary(accounts_dir / "accounts.db")
    node.clock.now = time.time()
    node.first("dana")
    service = AccountsService.server(node.oauth, port=0)
    threading.Thread(target=service.serve_forever, daemon=True).start()
    accounts_url = f"http://127.0.0.1:{service.server_address[1]}"
    root = node.store.user_by_name("root")
    (home / ".ragon" / "web" / "served-account.json").write_text(
        json.dumps({"user_id": root["user_id"], "username": "root"})
    )
    (config / "node-id").write_text(NODE_ID + "\n")
    (config / "node-advertise.json").write_text(
        json.dumps({"name": NODE_NAME, "auth": "primary", "primary": None})
    )
    admin = install_commands(home)
    port = claim()
    base = f"http://127.0.0.1:{port}"
    node.state.edit(web_origin=base)
    node.pass_test()
    env = {name: value for name, value in os.environ.items() if not name.startswith("XDG_")}
    env.update(HOME=str(home), RAGON_ADMIN_BIN=str(admin), RAGON_ACCOUNTS_URL=accounts_url)
    # A driver clicks faster than a person: on a fast machine it met the limit of five writes in a row.
    env.update(RAGON_ADMIN_RATE_WRITE_BURST="100")
    log = (tmp_path / "web.log").open("w")
    accounts_port = str(service.server_address[1])
    web = subprocess.Popen(
        [RAGON, "web", "serve", "--port", str(port), "--accounts-port", accounts_port],
        env=env,
        stdout=log,
        stderr=log,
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

    def drive(action, **extra):
        done = subprocess.run(
            [NODE, str(DRIVER), action],
            env=dict(
                os.environ,
                BASE=base,
                USER="root",
                PASSWORD=PASSWORD,
                NODE_NAME=NODE_NAME,
                NODE_PATH=str(Path(PLAYWRIGHT_DIR) / "node_modules"),
                **extra,
            ),
            capture_output=True,
            text=True,
            timeout=240,
            check=False,
        )
        assert done.returncode == 0, done.stderr[-3000:]
        return json.loads(done.stdout.strip().splitlines()[-1])

    drive.base = base
    yield node, drive
    # The model server is not there, so the app-server is still starting: a stop does not wait for it.
    web.terminate()
    try:
        web.wait(timeout=20)
    finally:
        web.kill()
        service.shutdown()
        log.close()


def test_an_administrators_account_page_lists_every_account_with_its_role(stack):
    node, drive = stack
    node.store.create_user("eli", PASSWORD)

    rows = drive("account-users")["rows"]

    assert sorted(rows) == [["dana", "user"], ["eli", "user"], ["root", "admin"]]


def test_approving_a_link_held_for_review_lets_that_person_sign_in_again(stack, monkeypatch):
    node, drive = stack
    # Another client registration is tested and active: links of the old one wait for a review.
    monkeypatch.setattr(enterprise_fake_provider, "CLIENT_ID", "ragon-web-app-2")
    node.state.edit(client_id="ragon-web-app-2")
    node.pass_test()
    assert node.sign_in()[1]["reason"] == "link-review"

    seen = drive("approve-link")

    assert "dana" in seen["before"] and "waiting for review" in seen["before"]
    assert "dana" in seen["after"] and "waiting for review" not in seen["after"]
    assert node.sign_in()[1].get("reason") != "link-review"


def test_endpoints_read_from_the_issuer_and_approved_are_staged_and_an_unreachable_issuer_is_refused(
    stack, provider
):
    with socket.socket() as refused:
        refused.bind(("127.0.0.1", 0))
        node, drive = stack
        node.state.edit(ca=provider["ca"])

        seen = drive(
            "endpoints",
            ISSUER=provider["issuer"],
            DEAD_ISSUER=f"https://localhost:{refused.getsockname()[1]}/realms/new",
        )

        assert seen["refused"] == "The change was not made."
        assert "No endpoints read yet." in seen["afterRefusal"]
        expected = {name: provider["issuer"] + path for name, path in ENDPOINTS.items()}
        staged = node.state.config("staged")
        assert staged["issuer"] == provider["issuer"]
        assert {name: staged["endpoints"][name] for name in ENDPOINTS} == expected
        assert staged["approved"]
        assert "These endpoints are approved." in seen["after"]
        assert all(url in seen["after"] for url in expected.values())


def test_the_mode_switched_on_the_page_is_the_servers_and_the_sign_in_screen_follows(stack):
    node, drive = stack
    before = node.state.state("policy_revision")

    seen = drive("mode")

    assert "Mode: Optional" in seen["start"]["status"] and seen["start"]["company"]
    # A wrong password at the second step changes nothing.
    assert seen["refused"]
    assert "Mode: Optional" in seen["afterRefusal"]["status"] and seen["afterRefusal"]["company"]
    assert "Mode: Off" in seen["off"]["status"] and not seen["off"]["company"]
    assert "Mode: Optional" in seen["optional"]["status"] and seen["optional"]["company"]
    assert node.state.mode() == "optional"
    assert int(node.state.state("policy_revision")) == int(before or 0) + 2


def test_an_admin_signed_in_with_the_company_account_opens_admin_and_changes_still_ask_the_password(
    claim,
    stack,
):
    """Tracker #1289: the company sign-in on the front page opens Admin, not its second step."""
    node, drive = stack
    dana = node.store.user_by_name("dana")
    node.store.reset_password("dana", first=True)  # an unlink needs another way to sign in
    node.flow.links.unlink(dana["user_id"])
    status, started = node.start_link(node.session("root"))
    assert status == 200, started
    assert node.linking(started)["ok"]
    before = node.state.state("policy_revision")
    idp, _url, asked = provider_stub(claim, node, drive.base)
    try:
        seen = drive("company")
    finally:
        idp.shutdown()

    assert asked  # the browser went to the provider, no password was typed
    assert "Mode: Optional" in seen["status"]
    assert seen["refused"]
    assert node.state.mode() == "optional"
    assert node.state.state("policy_revision") == before
