"""The shipped web server's Account page: sessions and phone pairing, driven in a real browser.

Audit surface "Web Account page": session revoke (one, then all, verified against a second session)
and phone pairing / unlink. The web server is the candidate's own `ragon web serve`; its account
adapter forwards to a real accounts service (the Python one, with its real store) that this test runs
in-process. The browser reads and clicks the page; every outcome is read from the accounts store.

Gated like the sibling browser tests: RAGON_E2E_RAGON is the candidate `ragon` binary and
RAGON_E2E_PLAYWRIGHT_DIR a directory whose node_modules holds playwright and a chromium.
RAGON_E2E_REQUIRE=1 turns a missing gate into a failure, so the release check cannot go green
without running it.
"""

import json
import os
import pwd
import shutil
import socket
import subprocess
import threading
import time
import urllib.error
import urllib.request
from pathlib import Path

import pytest

from dreamference.accounts import AccountsJwt, AccountsOauth, AccountsService, AccountsStore
from dreamference.accounts.accounts_bindings import AccountsBindings

DRIVER = Path(__file__).with_name("account_sessions_bindings_driver.js")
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
        not GATE and not REQUIRED, reason="needs RAGON_E2E_RAGON, RAGON_E2E_PLAYWRIGHT_DIR and node"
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
            urllib.request.urlopen(base + "/account", timeout=2)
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
        "store": store,
        "base": base,
        "login_url": login_url,
        "state": str(tmp_path / "state.json"),
    }
    web.terminate()
    web.wait(timeout=20)
    service.shutdown()


def drive(stack, action, **extra):
    env = dict(
        os.environ,
        BASE=stack["base"],
        STATE=stack["state"],
        LOGIN_URL=stack["login_url"],
        USER="alice",
        PASSWORD=PASSWORD,
        NODE_PATH=str(Path(PLAYWRIGHT_DIR) / "node_modules"),
        # The suite points HOME at a temp folder; the downloaded chromium lives under the real one.
        PLAYWRIGHT_BROWSERS_PATH=os.environ.get("PLAYWRIGHT_BROWSERS_PATH")
        or str(Path(pwd.getpwuid(os.getuid()).pw_dir) / ".cache" / "ms-playwright"),
        **extra,
    )
    done = subprocess.run(
        [NODE, str(DRIVER), action], env=env, capture_output=True, text=True, timeout=120
    )
    assert done.returncode == 0, done.stderr[-1500:]
    return json.loads(done.stdout.strip().splitlines()[-1])


def _alice_sessions(store):
    return store.sessions(store.user_by_name("alice")["user_id"])


def test_revoking_one_session_in_the_page_ends_that_session_only(stack):
    store = stack["store"]
    drive(stack, "signin")
    other = store.issue_refresh_token("alice", "ragon-web", "elsewhere-box")
    bystander = store.issue_refresh_token("bystander", "ragon-web", "bystander-box")
    listed = drive(stack, "sessions")["sessions"]
    assert any("elsewhere-box" in row for row in listed) and any(
        "this browser" in row for row in listed
    ), listed
    after = drive(stack, "revoke-other-session", OTHER_MACHINE="elsewhere-box")
    assert after["signedIn"] and not any("elsewhere-box" in row for row in after["sessions"])
    assert not store.refresh_token_valid(other)  # ended at the service, not only hidden by the page
    assert store.refresh_token_valid(bystander)
    assert len(_alice_sessions(store)) == 1  # this browser's own session is still there


def test_revoke_all_ends_every_session_including_this_browsers(stack):
    store = stack["store"]
    drive(stack, "signin")
    other = store.issue_refresh_token("alice", "ragon-web", "elsewhere-box")
    bystander = store.issue_refresh_token("bystander", "ragon-web", "bystander-box")
    out = drive(stack, "revoke-all")
    assert "2" in out["summary"], out  # the dialog counted both sessions before anything was ended
    assert not store.refresh_token_valid(other)
    assert _alice_sessions(store) == []
    assert store.refresh_token_valid(bystander)


def test_a_phone_paired_with_the_code_the_page_shows_is_listed_and_unlinks(stack):
    store = stack["store"]
    drive(stack, "signin")
    shown = drive(stack, "pair", KIND="telegram")["shown"]
    code = shown.split()[-1]
    user = store.user_by_name("alice")
    # The chat bridge redeems the code the page displayed: it must be a real, pending code of alice.
    AccountsBindings(store).redeem(code, "telegram", "4242")
    listed = drive(stack, "bindings")["bindings"]
    assert len(listed) == 1 and "telegram" in listed[0] and "4242" in listed[0], listed
    assert [b["chat_identity"] for b in AccountsBindings(store).list(user["user_id"])] == ["4242"]
    drive(stack, "unlink", KIND="telegram")
    assert AccountsBindings(store).list(user["user_id"]) == []
