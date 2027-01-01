"""The shipped public sign-in pages, driven in a real browser against a real accounts service.

Fake-tests audit rows 80 (browser /signin: password sign-in and the first-account form) and 83
(browser device approval). Row 84 (authorize screen): see the last test. The web server is the
candidate's own `ragon web serve`; its access adapter forwards to the real accounts service (the
Python one, with its real store) that this test runs in-process. The page is clicked in chromium and
every outcome is read from the accounts service, not from the page.

Gated like tests/test_accounts_page_browser.py (RAGON_E2E_RAGON, RAGON_E2E_PLAYWRIGHT_DIR,
RAGON_E2E_REQUIRE=1).
"""

import base64
import hashlib
import json
import os
import subprocess
import threading
import time
import urllib.error
import urllib.parse
import urllib.request
from pathlib import Path

import pytest

from dreamference.accounts import AccountsJwt, AccountsOauth, AccountsService, AccountsStore
from dreamference.accounts.accounts_forgejo_client import AccountsForgejoClient
from tests.test_accounts_page_browser import (  # noqa: F401 - the gate and the shared helpers
    GATE,
    NODE,
    PASSWORD,
    PLAYWRIGHT_DIR,
    RAGON,
    pytestmark,
)

DRIVER = Path(__file__).with_name("signin_page_driver.js")
# The web server's start: reached only when it never answers, and then it fails by name.
START_TIMEOUT_S = 30.0


def _accounts(tmp_path):
    store = AccountsStore(tmp_path / "accounts.db", primary_name="box", audit_sink=lambda _l: None)
    signer = AccountsJwt(tmp_path / "key.pem", AccountsService.issuer("box"), "node-1", "box")
    return AccountsOauth(store, signer, log=lambda _l: None)


def _start(claim, tmp_path, users, oauth=None):
    assert GATE, (
        "RAGON_E2E_REQUIRE=1 but RAGON_E2E_RAGON / RAGON_E2E_PLAYWRIGHT_DIR / node are not usable"
    )
    oauth = oauth or _accounts(tmp_path)
    store = oauth.store
    for name in users:
        store.create_user(name, PASSWORD)
    service = AccountsService.server(oauth, port=0)
    threading.Thread(target=service.serve_forever, daemon=True).start()
    home = tmp_path / "home"
    home.mkdir()
    if users:
        # A node serves one account: without this its root page does not offer the password form.
        (home / ".ragon" / "web").mkdir(parents=True)
        (home / ".ragon" / "web" / "served-account.json").write_text(
            json.dumps({"user_id": store.user_by_name(users[0])["user_id"], "username": users[0]})
        )
    port = claim()
    accounts_url = f"http://127.0.0.1:{service.server_address[1]}"
    env = dict(os.environ, HOME=str(home), RAGON_ACCOUNTS_URL=accounts_url)
    with (tmp_path / "web.log").open("wb") as log:
        web = subprocess.Popen(
            [
                RAGON,
                "web",
                "serve",
                "--port",
                str(port),
                "--accounts-port",
                str(service.server_address[1]),
            ],
            env=env,
            stdout=log,
            stderr=log,
        )
    base = f"http://127.0.0.1:{port}"
    # Waits for the event, the web server's answer, not for a time, on the monotonic clock: a step
    # of the wall clock ended a `time.time()` deadline with nothing listening, and the stack was
    # handed on as if it were up. A web server that exited (another process took the port between
    # the claim and its bind) is named at once, not polled for the rest of the 30 s.
    deadline = time.monotonic() + START_TIMEOUT_S
    answered = False
    while not answered and web.poll() is None and time.monotonic() < deadline:
        try:
            urllib.request.urlopen(base + "/signin", timeout=2)
            answered = True
        except urllib.error.HTTPError:
            answered = True
        except OSError:
            time.sleep(0.3)

    def give_up(reason):
        """Ends what was started, then fails: a stack without its web server is none to test."""
        if web.poll() is None:
            web.terminate()
        web.wait(timeout=20)
        service.shutdown()
        pytest.fail(reason)

    if web.poll() is not None:
        give_up(
            f"ragon web serve exited with code {web.returncode} before the stack was up on {base}"
        )
    if not answered:
        give_up(f"ragon web serve did not answer {base}/signin within {START_TIMEOUT_S:.0f} s")
    return {"store": store, "oauth": oauth, "accounts": accounts_url, "base": base}, web, service


@pytest.fixture
def stack(claim, tmp_path):
    made, web, service = _start(claim, tmp_path, ["alice"])
    yield made
    web.terminate()
    web.wait(timeout=20)
    service.shutdown()


@pytest.fixture
def empty_stack(claim, tmp_path):
    made, web, service = _start(claim, tmp_path, [])
    yield made
    web.terminate()
    web.wait(timeout=20)
    service.shutdown()


def drive(stack, action, user="alice", password=PASSWORD, **extra):
    env = dict(
        os.environ,
        BASE=stack["base"],
        USER=user,
        PASSWORD=password,
        NODE_PATH=str(Path(PLAYWRIGHT_DIR) / "node_modules"),
        **extra,
    )
    done = subprocess.run(
        [NODE, str(DRIVER), action], env=env, capture_output=True, text=True, timeout=120
    )
    assert done.returncode == 0, done.stderr[-1500:]
    return json.loads(done.stdout.strip().splitlines()[-1])


CODEX_CLIENT = "app_EMoamEEZ73f0CkXaXp7hrann"


def _form(url, fields):
    data = urllib.parse.urlencode(fields).encode()
    request = urllib.request.Request(url, data=data)
    try:
        with urllib.request.urlopen(request, timeout=10) as r:
            return r.status, json.loads(r.read())
    except urllib.error.HTTPError as e:
        return e.code, json.loads(e.read() or b"{}")


# ----- row 80: the page's password form and the first-account form -------------------------------


def _shown(result):
    """What a failure may print: the visible panel and the page's message, never the session storage."""
    return {"visible": result.get("visible"), "message": str(result.get("message", ""))[:200]}


def test_the_signin_form_opens_a_session_the_service_honours_and_a_wrong_password_opens_none(stack):
    store = stack["store"]
    # The right password first: the service backs off a name after a wrong one.
    ok = drive(stack, "signin")
    assert ok["visible"] == ["done"], _shown(ok)
    session = json.loads(ok["storage"]["ragon.session"])
    assert store.refresh_token_valid(session["refresh_token"])  # a real session at the service
    # The browser's session is attached to the node through /signin: the page posted it, the node accepted
    # it, and it carried the refresh token the page stored (an emptied grant or no attach fails here).
    assert ok["attach"]["posted"], "the sign-in page did not hand its session to the node"
    assert ok["attach"]["status"] == 200, _shown(ok["attach"])
    assert ok["attach"]["carriesStoredRefresh"], (
        "the hand-over did not carry the stored refresh token"
    )
    refused = drive(stack, "signin", password="not-the-password-at-all")
    assert refused["visible"] == ["signin"] and refused["message"], _shown(refused)
    assert not any("session" in key for key in refused["storage"])
    assert store.user_by_name("alice")["username"] == "alice"


def test_the_create_form_refuses_an_empty_node_with_its_own_command_and_then_adds_a_member(
    empty_stack,
):
    store = empty_stack["store"]
    refused = drive(empty_stack, "create", user="founder")
    # An empty node's first account is made on the node itself: the page says so and creates nothing.
    assert refused["visible"] == ["signin"] and "ragon-admin node user add" in refused["message"]
    assert store.list_users() == []
    store.create_user("founder", PASSWORD)  # what that command does
    made = drive(empty_stack, "create", user="newcomer")
    assert made["visible"] == ["done"], _shown(made)
    assert store.user_by_name("newcomer")["role"] != "admin"
    assert store.verify_password("newcomer", PASSWORD)
    assert store.refresh_token_valid(json.loads(made["storage"]["ragon.session"])["refresh_token"])
    taken = drive(
        empty_stack, "create", user="newcomer"
    )  # the same name again is refused, not merged
    assert taken["visible"] == ["signin"] and taken["message"]


# ----- row 83: the page's device approval, with a real RFC 8628 client ---------------------------


def _start_device(stack):
    status, entry = _form(stack["accounts"] + "/oauth/device/code", {"client_id": CODEX_CLIENT})
    assert status == 200 and entry["user_code"], entry
    return entry


def _poll(stack, entry):
    time.sleep(
        entry.get("interval", 5) + 0.5
    )  # an RFC 8628 client waits the interval or is told slow_down
    return _form(
        stack["accounts"] + "/oauth/token",
        {
            "grant_type": "urn:ietf:params:oauth:grant-type:device_code",
            "device_code": entry["device_code"],
            "client_id": CODEX_CLIENT,
        },
    )


def test_a_device_code_is_pending_until_the_page_approves_it_and_then_the_client_gets_a_session(
    stack,
):
    entry = _start_device(stack)
    assert _poll(stack, entry)[1].get("error") == "authorization_pending"
    done = drive(stack, "device-approve", USER_CODE=entry["user_code"])
    assert done["afterSignin"] == ["device"], _shown(done)
    assert done["requestInfo"], json.dumps(done["net"])  # the check step named the request
    status, tokens = _poll(stack, entry)
    assert status == 200 and tokens["access_token"], tokens
    assert stack["store"].refresh_token_valid(tokens["refresh_token"])


def test_denying_a_device_code_in_the_page_ends_the_clients_wait(stack):
    entry = _start_device(stack)
    drive(stack, "device-deny", USER_CODE=entry["user_code"])
    status, body = _poll(stack, entry)
    assert status == 400 and body["error"] == "access_denied"


# ----- row 84: Forgejo's authorization screen (the browser half; the installed Forgejo is a box proof) --


FORGE_NODE = "abcdef01-2345-4678-9abc-def012345678"
FORGE_SECRET = "forge-secret-1"
CALLBACK = "http://forge.test/user/oauth2/ragon/callback"


def _register_forgejo(stack):
    client = AccountsForgejoClient(
        f"forgejo-{FORGE_NODE}", hashlib.sha256(FORGE_SECRET.encode()).hexdigest(), (CALLBACK,)
    )
    stack["store"].put_forgejo_client(FORGE_NODE, client)
    return client.client_id


def test_the_authorize_page_sends_the_browser_back_with_a_code_that_signs_that_person_in(stack):
    client_id = _register_forgejo(stack)
    query = urllib.parse.urlencode(
        {"client_id": client_id, "redirect_uri": CALLBACK, "response_type": "code", "state": "st-1"}
    )
    done = drive(
        stack,
        "authorize",
        AUTH_URL=f"{stack['base']}/oauth/authorize?{query}",
        REDIRECT_PREFIX="http://forge.test/",
    )
    assert done["afterSignin"] == ["authorize"], _shown(done)
    landed = urllib.parse.urlsplit(done["landed"])
    assert f"{landed.scheme}://{landed.netloc}{landed.path}" == CALLBACK
    params = urllib.parse.parse_qs(landed.query)
    assert params["state"] == ["st-1"] and params["code"]
    # Forgejo's own step: the code the browser carried is worth a session for the person who allowed it.
    basic = base64.b64encode(f"{client_id}:{FORGE_SECRET}".encode()).decode()
    request = urllib.request.Request(
        stack["accounts"] + "/oauth/token",
        data=urllib.parse.urlencode(
            {
                "grant_type": "authorization_code",
                "code": params["code"][0],
                "redirect_uri": CALLBACK,
            }
        ).encode(),
        headers={"Authorization": "Basic " + basic},
    )
    with urllib.request.urlopen(request, timeout=10) as r:
        tokens = json.loads(r.read())
    me = urllib.request.Request(
        stack["accounts"] + "/oauth/userinfo",
        headers={"Authorization": "Bearer " + tokens["access_token"]},
    )
    with urllib.request.urlopen(me, timeout=10) as r:
        assert json.loads(r.read())["nickname"] == "alice"
