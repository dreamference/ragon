"""Browser sign-in of `ragon web` against the REAL accounts service (owner gate D1, 2026-12-20).

A stand-in for `/oauth/token` hid the 0.9.10.1 fault (the form sent no `client_id`, every sign-in was
refused), so nothing here stubs the accounts service: the real `AccountsService` runs in this process
on a loopback port with its own store, and the real web server and router run as the example
`signin_node` (ragon-rs/web/examples/signin_node.rs) on another, with a scratch home. Never the
installed ragon, never ports 3100, 8000 or 18000.

The release build runs this file with `RAGON_WEB_SIGNIN_NODE` pointing to its built example.
Ordinary pytest runs skip the node cases when that variable is unset.
"""

import http.client
import json
import os
import subprocess
import threading
from collections.abc import Callable, Iterator
from contextlib import contextmanager
from pathlib import Path

import pytest
from conftest import own_lan_address, reach_own_lan_address
from test_accounts_store import blank_password, empty_password_account

from dreamference.accounts.accounts_service import AccountsService
from dreamference.accounts.accounts_store import AccountsStore
from dreamference.config.config_path_resolver import ConfigPathResolver

NODE = os.environ.get("RAGON_WEB_SIGNIN_NODE", "")
needs_node = pytest.mark.skipif(
    not NODE,
    reason="RAGON_WEB_SIGNIN_NODE (the built signin_node example) is not set",
)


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
        return answer.status, data, set_cookies, {k.lower(): v for k, v in answer.headers.items()}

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
        status, data2, attached, session_headers = self.call(
            "POST", "/api/admin/v1/access/session", {"refresh_token": tokens.get("refresh_token")}
        )
        return (
            (status, data, cookies + attached, headers)
            if status == 200
            else (status, data2, [], session_headers)
        )

    def signed_in(self) -> bool:
        return self.call("GET", "/")[0] == 200


@contextmanager
def signin_world(
    node: str, base: Path, throttle_clock: Callable[[], float] | None = None
) -> Iterator[dict]:
    """The real accounts service and the real web server; the clock drives the shared password lock."""
    store = AccountsStore(base / "accounts.db", "node-a", throttle_clock=throttle_clock)
    store.create_user("t-fixture-owner", password())
    oauth = AccountsService.build(store)
    httpd = AccountsService.server(oauth, 0)
    thread = threading.Thread(target=httpd.serve_forever, daemon=True)
    thread.start()
    log = base / "web.log"
    lan = own_lan_address()
    try:
        args = [node, "0", f"127.0.0.1:{httpd.server_address[1]}", str(base / "node")]
        with (
            log.open("w") as stderr,
            subprocess.Popen(
                [*args, "--lan", lan] if lan else args,
                stdout=subprocess.PIPE,
                stderr=stderr,
                text=True,
            ) as proc,
        ):
            try:
                assert proc.stdout is not None
                line = proc.stdout.readline().strip()
                assert line.startswith("listening "), "signin_node did not start"
                port = int(line.rsplit(":", 1)[1])
                yield {"store": store, "log": log, "lan": lan, "audit": base, "port": port}
            finally:
                proc.kill()
    finally:
        httpd.shutdown()
        thread.join()
        httpd.server_close()
        store.db.close()


@pytest.fixture
def world(tmp_path, built_example):
    with signin_world(built_example(NODE), tmp_path / "web-signin") as started:
        yield started


@pytest.fixture
def throttled_world(tmp_path, monkeypatch, built_example):
    """The same with `[accounts] shared_throttle` on and a clock the test moves."""
    config = tmp_path / "config.toml"
    config.write_text("[accounts]\nshared_throttle = true\n")
    monkeypatch.setattr(ConfigPathResolver, "user_path", lambda: config)
    now = [1_000_000.0]
    base = tmp_path / "web-signin"
    with signin_world(built_example(NODE), base, lambda: now[0]) as started:
        yield {**started, "clock": now}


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


def loopback(world) -> Client:
    return Client("127.0.0.1", world["port"])


@needs_node
def test_a_right_username_and_password_signs_in_against_the_real_accounts_service(world):
    secret = account(world, "t-real-admin", "admin")
    status, _, _, _ = loopback(world).sign_in("t-real-admin", secret)
    assert status == 200


@needs_node
def test_a_wrong_password_and_an_unknown_name_get_the_same_plain_message(world):
    account(world, "t-real-wrong")
    a = loopback(world).sign_in("t-real-wrong", password())
    b = loopback(world).sign_in("t-real-nobody", password())
    assert a[0] == b[0] == 400

    def said(body: str) -> tuple[str, str]:
        error = json.loads(body)[
            "error"
        ]  # the request id differs per call: compare what a person reads
        return error["code"], error["message"]

    # The credential refusal itself, not a validation error that any malformed request would get.
    assert said(a[1])[0] == said(b[1])[0] == "invalid_grant", (a[1], b[1])
    assert said(a[1]) == said(b[1])


@needs_node
def test_signing_in_sets_an_httponly_samesite_session_cookie(world):
    secret = account(world, "t-real-cookie")
    status, _, cookies, _ = loopback(world).sign_in("t-real-cookie", secret, remember_device=True)
    assert status == 200 and cookies, "no Set-Cookie"
    assert all("httponly" in c.lower() and "samesite" in c.lower() for c in cookies)
    device = [c.lower() for c in cookies if c.startswith("ragon_browser_device_")]
    assert len(device) == 1
    assert "samesite=strict" in device[0]


@needs_node
def test_a_signed_in_browser_is_signed_in_and_two_browsers_of_one_account_are_independent(world):
    secret = account(world, "t-real-two")
    one, two = loopback(world), loopback(world)
    assert not one.signed_in()
    assert one.sign_in("t-real-two", secret, remember_device=True)[0] == 200
    assert two.sign_in("t-real-two", secret, remember_device=True)[0] == 200
    one.bearer = two.bearer = None  # the cookie alone carries the session from here
    assert one.signed_in() and two.signed_in()
    assert one.call("DELETE", "/api/admin/v1/access/session")[0] == 200
    assert not one.signed_in()
    assert two.signed_in(), "signing one browser out signed the other out"


@needs_node
def test_signing_out_kills_the_old_session_cookie(world):
    secret = account(world, "t-real-out")
    browser = loopback(world)
    # The page asks to be remembered (remember_device): only then does the node answer with the device cookie.
    browser.sign_in("t-real-out", secret, remember_device=True)
    old = dict(browser.cookies)
    assert browser.signed_in()
    browser.call("DELETE", "/api/admin/v1/access/session")
    replay = loopback(world)
    replay.cookies = old
    assert old, "no cookie to replay"
    assert not replay.signed_in()


@needs_node
def test_a_removed_account_is_signed_out_at_its_next_request(world):
    secret = account(world, "t-real-gone")
    browser = loopback(world)
    assert browser.sign_in("t-real-gone", secret, remember_device=True)[0] == 200
    browser.bearer = None
    assert browser.signed_in()
    world["store"].remove_user("t-real-gone")
    assert not browser.signed_in()


@needs_node
def test_a_reset_account_must_set_a_new_password_at_its_next_sign_in(world):
    account(world, "t-real-reset")
    one_time = world["store"].reset_password("t-real-reset")
    status, data, _, _ = loopback(world).sign_in("t-real-reset", one_time)
    assert status == 400
    assert json.loads(data)["error"]["code"] == "password_change_required"
    fresh = password()
    assert loopback(world).sign_in("t-real-reset", one_time, new_password=fresh)[0] == 200
    assert loopback(world).sign_in("t-real-reset", fresh)[0] == 200
    assert loopback(world).sign_in("t-real-reset", one_time)[0] != 200, (
        "the one-time password still works"
    )


@needs_node
@pytest.mark.parametrize("name", ["t-legacy-served", "t-legacy-other"])
@pytest.mark.parametrize("page", ["signin", "account"])
def test_node_pages_ask_for_a_new_password_for_empty_accounts(world, page, name):
    store = world["store"]
    account(world, "t-legacy-served")
    blank_password(store, "t-legacy-served")
    empty_password_account(store, "t-legacy-other")
    browser = loopback(world)

    def submit(**fields):
        if page == "signin":
            path = "/api/admin/v1/access/logins"
        else:
            path = "/api/admin/v1/account/token"
            fields["grant_type"] = "password"
        return browser.call("POST", path, {"username": name, "password": "", **fields})

    status, data, _, _ = submit()
    assert status == 400
    error = json.loads(data)["error"]
    assert (error["code"] if isinstance(error, dict) else error) == "password_change_required"
    replacement = password()
    assert submit(new_password=replacement)[0] == 200
    assert store.verify_password(name, replacement) is not None


REMOTE_EMPTY = (
    "An empty password works only on the node itself. "
    "Choose a new one there, or ask an administrator for a one-time password."
)


@needs_node
def test_served_page_uses_only_the_servers_account_for_empty_password_replacement(world):
    store = world["store"]
    account(world, "t-legacy-served")
    blank_password(store, "t-legacy-served")
    empty_password_account(store, "t-legacy-other")
    browser = loopback(world)

    def submit(name, **fields):
        return browser.call(
            "POST",
            "/api/admin/v1/access/logins",
            {"username": name, "password": "", "served_page": True, **fields},
        )

    status, data, _, _ = submit("t-legacy-other", new_password=password())
    assert (status, json.loads(data)["error"]["code"]) == (403, "wrong_account")
    status, data, _, _ = submit("t-legacy-served")
    assert (status, json.loads(data)["error"]["code"]) == (400, "password_change_required")
    replacement = password()
    assert submit("t-legacy-served", new_password=replacement)[0] == 200
    changed = store.verify_password("t-legacy-served", replacement) is not None
    assert changed


@needs_node
def test_local_and_remote_pages_mark_whether_empty_password_is_allowed(world):
    account(world, "t-legacy-served")
    remote = Client("127.0.0.1", world["port"], {"X-Forwarded-For": "192.0.2.10"})
    for path in ("/signin", "/"):
        assert 'data-remote-password="1"' not in loopback(world).call("GET", path)[1]
        assert 'data-remote-password="1"' in remote.call("GET", path)[1]


@needs_node
@pytest.mark.parametrize("name", ["t-legacy-served", "t-unknown"])
def test_remote_empty_password_is_refused_at_the_web_route(world, name):
    account(world, "t-legacy-served")
    blank_password(world["store"], "t-legacy-served")
    remote = Client("127.0.0.1", world["port"], {"X-Forwarded-For": "192.0.2.10"})
    status, data, _, _ = remote.call(
        "POST", "/api/admin/v1/access/logins", {"username": name, "password": ""}
    )
    error = json.loads(data)["error"]
    assert (status, error["code"], error["message"]) == (
        400,
        "empty_password_local_only",
        REMOTE_EMPTY,
    )


@needs_node
def test_no_pairing_route_exists(world):
    secret = account(world, "t-real-no-pairing")
    browser = loopback(world)
    paths = ("/pair", "/pair.js", "/devices/pair")
    payload = {"code": "ABCD1234ABCD", "name": "x"}
    for path in paths:
        status, page, _, headers = browser.call("GET", path, extra={"Accept": "text/html"})
        assert status == 401, path
        assert headers["content-type"].startswith("text/html")
        assert "Sign in" in page
    assert browser.call("POST", "/pair", payload)[0] == 401
    # Reach the router's fallback beyond the sign-in guard.
    assert browser.sign_in("t-real-no-pairing", secret, remember_device=True)[0] == 200
    assert browser.signed_in()
    for path in paths:
        assert browser.call("GET", path)[0] in (404, 410), path
    assert browser.call("POST", "/pair", payload)[0] in (404, 410)


@needs_node
def test_nothing_is_served_to_a_browser_without_a_session(world):
    browser = loopback(world)
    for path in ("/", "/devices", "/account"):
        assert browser.call("GET", path)[0] in (401, 403, 302, 303), path


@needs_node
@pytest.mark.own_lan_address
def test_ten_wrong_tries_from_the_home_network_address_lock_it_and_a_forged_header_changes_nothing(
    world, request
):
    lan = world["lan"]
    assert lan, "the sign-in gate needs a home-network address"
    secret = account(world, "t-real-lock")
    with reach_own_lan_address(request, world["port"]):
        _lock_from(lan, world, secret)
    assert loopback(world).sign_in("t-real-lock", secret)[0] == 200, (
        "the owner at the machine is never locked out"
    )


def _lock_from(lan: str, world, secret: str) -> None:
    for n in range(12):
        # a guesser that rotates a forged forwarding address on every try
        guesser = Client(lan, world["port"], {"X-Forwarded-For": f"203.0.113.{n}"})
        guesser.sign_in("t-real-lock", password())
    for headers in ({}, {"X-Forwarded-For": "203.0.113.250"}):
        status, _, _, reply = Client(lan, world["port"], headers).sign_in("t-real-lock", secret)
        assert status == 400, "a right password is refused while locked"
        assert 0 < int(reply.get("retry-after", "0")) <= 900


@needs_node
def test_ten_wrong_tries_from_one_proxied_address_lock_it_even_with_forged_forwarding(
    throttled_world,
):
    world = throttled_world
    secret = account(world, "t-real-lock")
    source = "192.0.2.1"

    def proxied(forged, seen=source):
        # The proxy appends its observed peer after the value supplied by the browser.
        return Client("127.0.0.1", world["port"], {"X-Forwarded-For": f"{forged}, {seen}"})

    def retry_after(reply):
        assert reply[0] == 400
        assert json.loads(reply[1])["error"]["code"] == "invalid_grant"
        return int(reply[3]["retry-after"])

    for n in range(10):
        failed = proxied(f"203.0.113.{n}").sign_in("t-real-lock", password())
        wait = retry_after(failed)
        assert wait == (900 if n == 9 else 2**n)
        if n < 9:
            world["clock"][0] += wait

    assert retry_after(proxied("203.0.113.250").sign_in("t-real-lock", secret)) == 900
    assert proxied("203.0.113.250", "192.0.2.2").sign_in("t-real-lock", secret)[0] == 200
    assert loopback(world).sign_in("t-real-lock", secret)[0] == 200
    world["clock"][0] += 900
    assert proxied("203.0.113.250").sign_in("t-real-lock", secret)[0] == 200


@needs_node
def test_the_password_is_in_no_log_of_the_web_server(world):
    secret = account(world, "t-real-log")
    loopback(world).sign_in("t-real-log", secret)
    loopback(world).sign_in("t-real-log", "wrong-" + secret)
    text = world["log"].read_text()
    if secret in text:
        pytest.fail("the web server log contains a fixture password", pytrace=False)


def test_an_account_with_an_empty_password_cannot_be_made():
    """Owner ruling B2: empty passwords are no longer allowed anywhere; the store refuses one."""
    import tempfile

    store = AccountsStore(Path(tempfile.mkdtemp()) / "a.db", "node-a")
    with pytest.raises(Exception):  # noqa: B017 - the error type is the implementer's choice
        store.create_user("t-empty", "")
    with pytest.raises(Exception):  # noqa: B017
        store.set_password("t-empty", "")
