"""The shipped web server's Account page, driven in a real browser against a real accounts service.

Fake-tests audit rows 87 (sign-out / revocation), 88 (API-key mint, display, revoke) and 89
(password change, self-delete). The web server is the candidate's own `ragon web serve`; its account
adapter forwards to a real accounts service (the Python one, with its real store) that this test
runs in-process. The browser reads and clicks the page; every outcome is then read from the
accounts store, not from the page.

Gated: RAGON_E2E_RAGON is the candidate `ragon` binary and RAGON_E2E_PLAYWRIGHT_DIR a directory whose
node_modules holds playwright (and a downloaded chromium). RAGON_E2E_REQUIRE=1 turns a missing gate
into a failure, so the release-check job cannot go green without running it.
"""

import json
import os
import shutil
import socket
import subprocess
import threading
import time
import urllib.error
import urllib.parse
import urllib.request
from pathlib import Path

import pytest

from dreamference.accounts import (
    AccountsError,
    AccountsJwt,
    AccountsOauth,
    AccountsService,
    AccountsStore,
)

DRIVER = Path(__file__).with_name("accounts_page_driver.js")
RAGON = os.environ.get("RAGON_E2E_RAGON", "")
PLAYWRIGHT_DIR = os.environ.get("RAGON_E2E_PLAYWRIGHT_DIR", "")
REQUIRED = os.environ.get("RAGON_E2E_REQUIRE") == "1"
NODE = shutil.which("node")
GATE = bool(
    RAGON
    and PLAYWRIGHT_DIR
    and NODE
    and Path(PLAYWRIGHT_DIR, "node_modules", "playwright").is_dir()
)

pytestmark = [
    pytest.mark.installed_binary,
    pytest.mark.skipif(
        not GATE and not REQUIRED,
        reason="needs RAGON_E2E_RAGON, RAGON_E2E_PLAYWRIGHT_DIR and node",
    ),
]

PASSWORD = "first-password-long-enough"


def _free_port() -> int:
    with socket.socket() as s:
        s.bind(("127.0.0.1", 0))
        return s.getsockname()[1]


@pytest.fixture
def stack(tmp_path):
    assert GATE, (
        "RAGON_E2E_REQUIRE=1 but RAGON_E2E_RAGON / RAGON_E2E_PLAYWRIGHT_DIR / node are not usable"
    )
    store = AccountsStore(tmp_path / "accounts.db", primary_name="box", audit_sink=lambda _l: None)
    signer = AccountsJwt(tmp_path / "key.pem", AccountsService.issuer("box"), "node-1", "box")
    store.create_user("alice", PASSWORD)
    # The first account is the admin; a second one must stay untouched by everything below.
    store.create_user("bystander", PASSWORD)
    service = AccountsService.server(AccountsOauth(store, signer, log=lambda _l: None), port=0)
    threading.Thread(target=service.serve_forever, daemon=True).start()
    home = tmp_path / "home"
    home.mkdir()
    port = _free_port()
    env = dict(
        os.environ,
        HOME=str(home),
        RAGON_ACCOUNTS_URL=f"http://127.0.0.1:{service.server_address[1]}",
    )
    web = subprocess.Popen(
        [RAGON, "web", "serve", "--port", str(port)],
        env=env,
        stdout=subprocess.DEVNULL,
        stderr=subprocess.DEVNULL,
    )
    base = f"http://127.0.0.1:{port}"
    deadline = time.time() + 30
    while time.time() < deadline:
        try:
            urllib.request.urlopen(base + "/login", timeout=2)
            break
        except urllib.error.HTTPError:
            break
        except OSError:
            time.sleep(0.3)
    login_url = (
        subprocess.run(
            [RAGON, "web", "open", "--print-url"],
            env=env,
            capture_output=True,
            text=True,
            timeout=30,
        )
        .stdout.strip()
        .splitlines()[0]
    )
    yield {
        "service_url": f"http://127.0.0.1:{service.server_address[1]}",
        "store": store,
        "base": base,
        "accounts": f"http://127.0.0.1:{service.server_address[1]}",
        "login_url": login_url,
        "state": str(tmp_path / "state.json"),
    }
    web.terminate()
    web.wait(timeout=20)
    service.shutdown()


def drive(stack, action, **extra):
    extra.setdefault("USER", "alice")
    env = dict(
        os.environ,
        BASE=stack["base"],
        STATE=stack["state"],
        LOGIN_URL=stack["login_url"],
        PASSWORD=PASSWORD,
        NODE_PATH=str(Path(PLAYWRIGHT_DIR) / "node_modules"),
        **extra,
    )
    done = subprocess.run(
        [NODE, str(DRIVER), action], env=env, capture_output=True, text=True, timeout=120
    )
    assert done.returncode == 0, done.stderr[-1500:]
    return json.loads(done.stdout.strip().splitlines()[-1])


def refresh_status(stack, token):
    """Submits the refresh credential to the real refresh grant; returns the HTTP status."""
    body = urllib.parse.urlencode(
        {"grant_type": "refresh_token", "refresh_token": token, "client_id": "ragon-web"}
    ).encode()
    request = urllib.request.Request(
        stack["accounts"] + "/oauth/token",
        data=body,
        method="POST",
        headers={"Content-Type": "application/x-www-form-urlencoded"},
    )
    try:
        with urllib.request.urlopen(request, timeout=10) as answer:
            return answer.status
    except urllib.error.HTTPError as error:
        return error.code


def refresh_grant_status(stack, token):
    """The accounts service's answer to a real refresh grant with this token (400 = rejected)."""
    body = urllib.parse.urlencode(
        {"grant_type": "refresh_token", "refresh_token": token, "client_id": "ragon-web"}
    ).encode()
    request = urllib.request.Request(stack["service_url"] + "/oauth/token", data=body)
    try:
        with urllib.request.urlopen(request, timeout=10) as answer:
            return answer.status
    except urllib.error.HTTPError as err:
        return err.code


def test_sign_out_revokes_this_browsers_session_and_only_that_one(stack):
    store = stack["store"]
    first = drive(stack, "signin")["stored"]
    assert first["refresh"] and store.refresh_token_valid(first["refresh"])
    other = store.issue_refresh_token(
        "alice", "ragon-web", "elsewhere"
    )  # a second signed-in session
    after = drive(stack, "signout")["stored"]
    assert after == {"token": None, "refresh": None}
    assert not store.refresh_token_valid(
        first["refresh"]
    )  # revoked at the service, not only forgotten
    assert store.refresh_token_valid(other)
    # The real refresh grant, not the store predicate: signed-out credential refused, the other works.
    assert refresh_grant_status(stack, first["refresh"]) == 400
    assert refresh_grant_status(stack, other) == 200
    assert refresh_status(stack, first["refresh"]) == 400  # the refresh grant rejects it
    assert refresh_status(stack, other) == 200  # and still honours the other session


def test_revoking_one_listed_session_ends_that_session_and_no_other(stack):
    store = stack["store"]
    mine = drive(stack, "signin")["stored"]["refresh"]
    target, _ = store.open_session("alice", "ragon-web", "target-box")
    sibling, _ = store.open_session("alice", "ragon-web", "sibling-box")
    stranger, _ = store.open_session("bystander", "ragon-web", "stranger-box")
    shown = drive(stack, "revoke-session", MACHINE="target-box")["listed"]
    assert not any("target-box" in row for row in shown)
    assert any("sibling-box" in row for row in shown)
    # Real refresh grants: the revoked session is refused; every other one still refreshes.
    assert refresh_grant_status(stack, target) == 400
    assert refresh_grant_status(stack, sibling) == 200
    assert refresh_grant_status(stack, mine) == 200
    assert refresh_grant_status(stack, stranger) == 200


def test_revoke_all_ends_every_session_of_this_account_and_none_of_another(stack):
    store = stack["store"]
    mine = drive(stack, "signin")["stored"]["refresh"]
    others = [store.open_session("alice", "ragon-web", m)[0] for m in ("one-box", "two-box")]
    stranger, _ = store.open_session("bystander", "ragon-web", "stranger-box")
    listed = drive(stack, "revoke-all")["confirmList"]
    assert any("one-box" in row for row in listed) and any("two-box" in row for row in listed)
    assert [refresh_grant_status(stack, t) for t in [mine, *others]] == [400, 400, 400]
    assert refresh_grant_status(stack, stranger) == 200


def test_a_key_minted_in_the_page_is_the_key_shown_and_revoking_it_kills_that_key(stack):
    store = stack["store"]
    drive(stack, "signin")
    minted = drive(stack, "mint-key", KEY_NAME="sdk-key")
    assert minted["key"] and minted["key"] in minted["snippet"]
    assert (
        store.verify_key(minted["key"])["username"] == "alice"
    )  # the displayed key really authenticates
    drive(stack, "revoke-key", KEY_NAME="sdk-key")
    assert store.verify_key(minted["key"]) is None


def test_password_change_through_the_form_replaces_the_credential(stack):
    store = stack["store"]
    drive(stack, "signin")
    drive(stack, "change-password", NEW_PASSWORD="second-password-long-enough")
    assert store.verify_password("alice", "second-password-long-enough")
    assert not store.verify_password("alice", PASSWORD)


def test_self_delete_removes_that_account_and_not_the_other(stack):
    # The first account is the last admin and the service refuses to delete it, so the second account
    # signs in through the form and deletes itself; the admin must stay.
    store = stack["store"]
    drive(stack, "signin", USER="bystander")
    drive(stack, "delete-account", USER="bystander")
    with pytest.raises(AccountsError):
        store.user_by_name("bystander")
    assert store.user_by_name("alice")
