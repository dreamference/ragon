"""Phone pairing/unlink and forced password replacement on the shipped web pages, in a real browser.

Fake-tests audit, 'Web Account page' (no end-to-end test): the shipped `ragon web serve` and its v1
account adapter forward to a real accounts service (the Python one, with its real store, run
in-process); a real chromium reads and clicks `/account` and `/signin`. Every outcome is read from the
accounts store, never from the page alone. Sign-in, key mint/revoke, password change, self-delete and
sign-out belong to a sibling Account page browser test that is not on this branch yet (stacked work).

Gated: RAGON_E2E_RAGON is the candidate `ragon` binary and RAGON_E2E_PLAYWRIGHT_DIR a directory whose
node_modules holds playwright (and a downloaded chromium). RAGON_E2E_REQUIRE=1 turns a missing gate
into a failure. Nothing in the release-check workflow selects this module yet: run it explicitly with
RAGON_E2E_REQUIRE=1 and both gate variables set until that job is wired to do so.
"""

import json
import os
import pwd
import re
import shutil
import socket
import subprocess
import threading
import time
import urllib.error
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
from dreamference.accounts.accounts_bindings import AccountsBindings

DRIVER = Path(__file__).with_name("accounts_page_flows_driver.js")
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
NEW_PASSWORD = "second-password-long-enough"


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
        "store": store,
        "base": base,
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
        NODE_PATH=str(Path(PLAYWRIGHT_DIR) / "node_modules"),
    )
    # The suite points HOME at a scratch dir; chromium stays where playwright downloaded it.
    env.setdefault(
        "PLAYWRIGHT_BROWSERS_PATH",
        str(Path(pwd.getpwuid(os.getuid()).pw_dir, ".cache", "ms-playwright")),
    )
    env.update({"PASSWORD": PASSWORD, "NEW_PASSWORD": NEW_PASSWORD, **extra})
    done = subprocess.run(
        [NODE, str(DRIVER), action], env=env, capture_output=True, text=True, timeout=120
    )
    assert done.returncode == 0, done.stderr[-1500:]
    return json.loads(done.stdout.strip().splitlines()[-1])


def test_pairing_in_the_page_makes_a_code_the_bridge_can_redeem_and_remove_unlinks_it(stack):
    store = stack["store"]
    bindings = AccountsBindings(store)
    alice, other = (
        store.user_by_name("alice")["user_id"],
        store.user_by_name("bystander")["user_id"],
    )
    drive(stack, "account-signin")
    shown = drive(stack, "pair", KIND="signal")["shown"]
    code = re.search(r"([A-Z0-9]{4,})\s*$", shown).group(1)
    # The bridge (the phone's side) redeems the code the page showed: it binds alice, not the other account.
    bindings.redeem(code, "signal", "+15550100")
    assert [b["chat_identity"] for b in bindings.list(alice)] == ["+15550100"]
    assert bindings.list(other) == []
    rows = drive(stack, "bindings")["rows"]
    assert any("signal" in r.lower() and "+15550100" in r for r in rows), rows
    drive(stack, "unlink", KIND="signal")
    assert bindings.list(alice) == []  # unlinked at the service, not only hidden by the page
    with pytest.raises(AccountsError):
        bindings.redeem(code, "signal", "+15550101")  # the used code is spent


def test_the_signin_page_makes_a_reset_account_choose_a_new_password(stack):
    store = stack["store"]
    one_time = store.reset_password("bystander")
    result = drive(stack, "login-must-change", USER="bystander", PASSWORD=one_time)
    assert "done" in result["sections"], (result["message"], "\n".join(result["net"]))
    assert store.verify_password("bystander", NEW_PASSWORD)
    assert not store.verify_password("bystander", one_time)
    assert not store.user_by_name("bystander")["must_change"]


@pytest.mark.xfail(
    strict=True,
    reason="product bug: /account has no new-password field, so a reset account only sees 'Sign in failed.'; "
    "remove this mark with the fix (strict: an unexpected pass fails the run)",
)
def test_the_account_page_lets_a_reset_account_replace_its_one_time_password(stack):
    store = stack["store"]
    one_time = store.reset_password("bystander")
    result = drive(stack, "account-must-change", USER="bystander", PASSWORD=one_time)
    assert result["newPasswordOffered"], f"dead end: the page only said {result['status']!r}"
    assert store.verify_password("bystander", NEW_PASSWORD)
    assert not store.user_by_name("bystander")["must_change"]
