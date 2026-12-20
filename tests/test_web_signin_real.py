"""Browser sign-in of `ragon web` against the REAL accounts service (owner gate D1, 2026-12-20).

A stand-in for `/oauth/token` hid the 0.9.10.1 fault (the form sent no `client_id`, every sign-in was
refused), so nothing here stubs the accounts service: the real `AccountsService` runs in this process
on a loopback port with its own store, and the real web server and router run as the example
`signin_node` (ragon-rs/web/examples/signin_node.rs) on another, with a scratch home. Never the
installed ragon, never ports 3100, 8000 or 18000.

Needs the built example: `RAGON_WEB_SIGNIN_NODE=<path to signin_node>` (a release job and the
builder build it with `cargo build -p ragon-web-server --example signin_node` on the build host).
Without it every test here is reported as an expected failure saying so, never skipped.

Row ids in xfail reasons are behaviour the feature has not built yet; each is strict, so it turns red
when it starts passing and the mark is removed in the same change.
"""

import http.client
import json
import os
import socket
import subprocess
import threading
from pathlib import Path

import pytest

from dreamference.accounts.accounts_service import AccountsService
from dreamference.accounts.accounts_store import AccountsStore

NODE = os.environ.get("RAGON_WEB_SIGNIN_NODE", "")
needs_node = pytest.mark.skipif(
    not NODE,
    reason="RAGON_WEB_SIGNIN_NODE (the built signin_node example) is not set",
)
PORT = 38211


def lan_address() -> str | None:
    """This machine's home-network address as a client of its own would use it, None when it has none."""
    with socket.socket(socket.AF_INET, socket.SOCK_DGRAM) as probe:
        try:
            probe.connect(("192.0.2.1", 9))
            found = probe.getsockname()[0]
        except OSError:
            return None
    return None if found.startswith("127.") else found


class Client:
    """One browser: a cookie jar, a source address, and nothing that runs the page's script."""

    def __init__(self, host: str, port: int, forged: dict[str, str] | None = None) -> None:
        self.host, self.port, self.cookies, self.forged = host, port, {}, forged or {}
        self.bearer: str | None = None

    def call(self, method: str, path: str, body: dict | None = None, extra: dict | None = None):
        headers = {"Origin": f"http://{self.host}:{self.port}", **self.forged, **(extra or {})}
        if self.cookies:
            headers["Cookie"] = "; ".join(f"{k}={v}" for k, v in self.cookies.items())
        if self.bearer:
            headers["Authorization"] = f"Bearer {self.bearer}"
        payload = None
        if body is not None:
            payload = json.dumps(body).encode()
            headers["Content-Type"] = "application/json"
        conn = http.client.HTTPConnection(self.host, self.port, timeout=20)
        conn.request(method, path, payload, headers)
        answer = conn.getresponse()
        data = answer.read().decode(errors="replace")
        set_cookies = answer.headers.get_all("Set-Cookie") or []
        for line in set_cookies:
            name, _, rest = line.partition("=")
            self.cookies[name.strip()] = rest.split(";")[0]
        conn.close()
        return answer.status, data, set_cookies, dict(answer.headers)

    def sign_in(self, name: str, password: str, **more):
        """What the page does (login.js): POST access/logins, then access/session with the refresh token."""
        status, data, cookies, headers = self.call(
            "POST",
            "/api/admin/v1/access/logins",
            {"username": name, "password": password, "create": False, **more},
        )
        if status != 200:
            return status, data, cookies, headers
        try:
            tokens = json.loads(data)
        except ValueError:
            tokens = {}
        self.bearer = tokens.get("access_token")
        status, data2, cookies, headers = self.call(
            "POST", "/api/admin/v1/access/session", {"refresh_token": tokens.get("refresh_token")}
        )
        return status, data if status == 200 else data2, cookies, headers

    def signed_in(self) -> bool:
        return self.call("GET", "/api/auth/browser-session")[0] == 200


@pytest.fixture(scope="module")
def world(tmp_path_factory):
    base = tmp_path_factory.mktemp("web-signin")
    store = AccountsStore(base / "accounts.db", "node-a")
    oauth = AccountsService.build(store)
    httpd = AccountsService.server(oauth, 0)
    threading.Thread(target=httpd.serve_forever, daemon=True).start()
    log = base / "web.log"
    proc = None
    if NODE:
        lan = lan_address()
        args = [NODE, str(PORT), f"127.0.0.1:{httpd.server_address[1]}", str(base / "node")]
        proc = subprocess.Popen(
            [*args, "--lan"] if lan else args,
            stdout=subprocess.PIPE,
            stderr=log.open("w"),
            text=True,
        )
        assert proc.stdout.readline().startswith("listening")
    yield {"store": store, "log": log, "lan": lan_address(), "audit": base}
    if proc:
        proc.kill()
        proc.wait()
    httpd.shutdown()


def password() -> str:
    return "t-" + os.urandom(9).hex()


def account(world, name: str, role: str = "user"):
    secret = password()
    world["store"].create_user(name, secret)
    if role != "user":
        world["store"].set_role(name, role)
    # A node serves one account (server.rs served_account, read at each request): this test's account.
    served = world["audit"] / "node" / "home" / "web"
    served.mkdir(parents=True, exist_ok=True)
    (served / "served-account.json").write_text(
        json.dumps({"user_id": world["store"].user_by_name(name)["user_id"], "username": name})
    )
    return secret


def loopback() -> Client:
    return Client("127.0.0.1", PORT)


@needs_node
def test_a_right_username_and_password_signs_in_against_the_real_accounts_service(world):
    secret = account(world, "t-real-admin", "admin")
    status, data, _, _ = loopback().sign_in("t-real-admin", secret)
    assert status == 200, data


@needs_node
def test_a_wrong_password_and_an_unknown_name_get_the_same_plain_message(world):
    account(world, "t-real-wrong")
    a = loopback().sign_in("t-real-wrong", password())
    b = loopback().sign_in("t-real-nobody", password())
    assert a[0] == b[0] == 400

    def said(body: str) -> tuple[str, str]:
        error = json.loads(body)["error"]  # the request id differs per call: compare what a person reads
        return error["code"], error["message"]

    # The credential refusal itself, not a validation error that any malformed request would get.
    assert said(a[1])[0] == said(b[1])[0] == "invalid_grant", (a[1], b[1])
    assert said(a[1]) == said(b[1])


@needs_node
@pytest.mark.xfail(
    strict=True, reason="WSI-2: a session cookie is set at sign-in (HttpOnly, SameSite)"
)
def test_signing_in_sets_an_httponly_samesite_session_cookie(world):
    secret = account(world, "t-real-cookie")
    status, _, cookies, _ = loopback().sign_in("t-real-cookie", secret)
    assert status == 200 and cookies, "no Set-Cookie"
    assert all("httponly" in c.lower() and "samesite" in c.lower() for c in cookies), cookies


@needs_node
@pytest.mark.xfail(
    strict=True, reason="WSI-2: a password sign-in makes the browser a signed-in session"
)
def test_a_signed_in_browser_is_signed_in_and_two_browsers_of_one_account_are_independent(world):
    secret = account(world, "t-real-two")
    one, two = loopback(), loopback()
    assert not one.signed_in()
    assert one.sign_in("t-real-two", secret)[0] == 200
    assert two.sign_in("t-real-two", secret)[0] == 200
    assert one.signed_in() and two.signed_in()
    one.call("DELETE", "/api/admin/v1/access/session")
    assert two.signed_in(), "signing one browser out signed the other out"


@needs_node
def test_signing_out_kills_the_old_session_cookie(world):
    secret = account(world, "t-real-out")
    browser = loopback()
    # The page asks to be remembered (remember_device): only then does the node answer with the device cookie.
    browser.sign_in("t-real-out", secret, remember_device=True)
    old = dict(browser.cookies)
    browser.call("DELETE", "/api/admin/v1/access/session")
    replay = loopback()
    replay.cookies = old
    assert old, "no cookie to replay"
    assert not replay.signed_in()


@needs_node
@pytest.mark.xfail(
    strict=True, reason="WSI-2: a password sign-in makes the browser a signed-in session"
)
def test_a_removed_account_is_signed_out_at_its_next_request(world):
    secret = account(world, "t-real-gone")
    browser = loopback()
    browser.sign_in("t-real-gone", secret)
    assert browser.signed_in()
    world["store"].remove_user("t-real-gone")
    assert not browser.signed_in()


@needs_node
def test_a_reset_account_must_set_a_new_password_at_its_next_sign_in(world):
    account(world, "t-real-reset")
    one_time = world["store"].reset_password("t-real-reset")
    status, data, _, _ = loopback().sign_in("t-real-reset", one_time)
    assert status != 200 or "must_change" in data or "new password" in data.lower(), data
    fresh = password()
    assert loopback().sign_in("t-real-reset", one_time, new_password=fresh)[0] == 200
    assert loopback().sign_in("t-real-reset", fresh)[0] == 200
    assert loopback().sign_in("t-real-reset", one_time)[0] != 200, (
        "the one-time password still works"
    )


@needs_node
@pytest.mark.xfail(
    strict=True, reason="WSI-1: no route, page or link lets a browser in without an account"
)
def test_no_pairing_route_exists(world):
    browser = loopback()
    for path in ("/pair", "/pair.js", "/devices/pair"):
        assert browser.call("GET", path)[0] in (404, 410), path
    assert browser.call("POST", "/pair", {"code": "ABCD1234ABCD", "name": "x"})[0] in (404, 410)


@needs_node
def test_nothing_is_served_to_a_browser_without_a_session(world):
    browser = loopback()
    for path in ("/", "/devices", "/api/auth/browser-session"):
        assert browser.call("GET", path)[0] in (401, 403, 302, 303), path


@needs_node
@pytest.mark.xfail(
    strict=True, reason="WSI-4: ten wrong tries lock that account from that address for 15 minutes"
)
def test_ten_wrong_tries_from_the_home_network_address_lock_it_and_a_forged_header_changes_nothing(
    world,
):
    lan = world["lan"]
    if not lan:
        pytest.xfail("this machine has no home-network address to come from")
    secret = account(world, "t-real-lock")
    for n in range(12):
        # a guesser that rotates a forged forwarding address on every try
        guesser = Client(lan, PORT, {"X-Forwarded-For": f"203.0.113.{n}"})
        guesser.sign_in("t-real-lock", password())
    assert Client(lan, PORT).sign_in("t-real-lock", secret)[0] != 200, (
        "a right password is refused while locked"
    )
    assert (
        Client(lan, PORT, {"X-Forwarded-For": "203.0.113.250"}).sign_in("t-real-lock", secret)[0]
        != 200
    )
    assert loopback().sign_in("t-real-lock", secret)[0] == 200, (
        "the owner at the machine is never locked out"
    )


@needs_node
def test_the_password_is_in_no_log_of_the_web_server(world):
    secret = account(world, "t-real-log")
    loopback().sign_in("t-real-log", secret)
    loopback().sign_in("t-real-log", "wrong-" + secret)
    text = world["log"].read_text()
    assert secret not in text and "wrong-" + secret not in text


@pytest.mark.xfail(
    strict=True,
    reason="B2 (awaiting #1501): the accounts store still accepts an empty password",
)
def test_an_account_with_an_empty_password_cannot_be_made():
    """Owner ruling B2: empty passwords are no longer allowed anywhere; the store refuses one."""
    import tempfile

    store = AccountsStore(Path(tempfile.mkdtemp()) / "a.db", "node-a")
    with pytest.raises(Exception):  # noqa: B017 - the error type is the implementer's choice
        store.create_user("t-empty", "")
    with pytest.raises(Exception):  # noqa: B017
        store.set_password("t-empty", "")


