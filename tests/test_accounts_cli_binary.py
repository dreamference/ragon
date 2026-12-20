"""The candidate `ragon` command line, signing in to a real accounts service.

Fake-tests audit rows 81 (live status), 82 (single-session logout) and 85 (refresh rotation through the
launcher). The binary is the candidate's own launcher; the issuer is the real Python accounts service
with its real store, run in-process and pinned with DREAMFERENCE_VLLM_HOST. Every outcome is read
from the service (is that session's refresh token still valid), not from the binary's own words.

Gated: RAGON_E2E_RAGON is the candidate `ragon` binary; RAGON_E2E_REQUIRE=1 turns a missing gate into
a failure, so the release-check job cannot go green without running it.
"""

import json
import os
import subprocess
import threading

import pytest

from dreamference.accounts import AccountsJwt, AccountsOauth, AccountsService, AccountsStore

RAGON = os.environ.get("RAGON_E2E_RAGON", "")
REQUIRED = os.environ.get("RAGON_E2E_REQUIRE") == "1"
pytestmark = [
    pytest.mark.installed_binary,
    pytest.mark.skipif(
        not RAGON and not REQUIRED, reason="needs RAGON_E2E_RAGON (the candidate ragon)"
    ),
]
PASSWORD = "first-password-long-enough"


@pytest.fixture
def stack(tmp_path):
    assert RAGON, "RAGON_E2E_REQUIRE=1 but RAGON_E2E_RAGON is not set"
    store = AccountsStore(tmp_path / "accounts.db", primary_name="box", audit_sink=lambda _l: None)
    signer = AccountsJwt(tmp_path / "key.pem", AccountsService.issuer("box"), "node-1", "box")
    store.create_user("alice", PASSWORD)
    oauth = AccountsOauth(store, signer, log=lambda _l: None)
    grants = []  # (status, error) of every password grant the service answered
    real_grant = oauth.password_grant

    def recording(fields, *rest):
        answer = real_grant(fields, *rest)
        grants.append((answer[0], answer[2].get("error")))
        return answer

    oauth.password_grant = recording
    service = AccountsService.server(oauth, port=0)
    threading.Thread(target=service.serve_forever, daemon=True).start()
    yield {
        "store": store,
        "url": f"http://127.0.0.1:{service.server_address[1]}",
        "tmp": tmp_path,
        "grants": grants,
    }
    service.shutdown()
    service.server_close()


def ragon(stack, home, *args, stdin=""):
    """Runs the candidate launcher with its own home, pinned to the test accounts service."""
    path = stack["tmp"] / home
    path.mkdir(exist_ok=True)
    env = dict(
        os.environ,
        HOME=str(stack["tmp"]),
        CODEX_HOME=str(path),
        RAGON_HOME=str(path),
        DREAMFERENCE_VLLM_HOST=stack["url"],
    )
    for name in ("RAGON_NODE", "RAGON_API_KEY", "OPENAI_API_KEY"):
        env.pop(name, None)
    return subprocess.run(
        [RAGON, *args], input=stdin, capture_output=True, text=True, env=env, timeout=90
    )


def sign_in(stack, home, password=PASSWORD):
    return ragon(
        stack, home, "login", "--username", "alice", "--password-stdin", stdin=password + "\n"
    )


def tokens_of(stack, home):
    """Every refresh token the launcher keeps in this home (read from its credential file)."""
    found = []

    def walk(node):
        if isinstance(node, dict):
            for key, value in node.items():
                if key == "refresh_token" and isinstance(value, str):
                    found.append(value)
                else:
                    walk(value)
        elif isinstance(node, list):
            for value in node:
                walk(value)

    for file in (stack["tmp"] / home).glob("*.json"):
        walk(json.loads(file.read_text()))
    return found


def test_a_wrong_password_signs_nobody_in(stack):
    done = sign_in(stack, "home", "not-the-password-at-all")
    assert done.returncode != 0
    assert (400, "invalid_grant") in stack["grants"]  # the service itself refused the password
    assert tokens_of(stack, "home") == []
    assert ragon(stack, "home", "login", "status").returncode != 0


def test_status_is_the_live_account_and_a_session_the_service_ended_is_not_signed_in(stack):
    assert sign_in(stack, "home").returncode == 0
    live = ragon(stack, "home", "login", "status")
    assert live.returncode == 0 and "alice" in live.stdout
    (refresh,) = tokens_of(stack, "home")
    assert stack["store"].refresh_token_valid(refresh)
    assert stack["store"].revoke_refresh_token(refresh)
    assert not stack["store"].refresh_token_valid(refresh)  # the service really ended it
    dead = ragon(stack, "home", "login", "status")
    assert dead.returncode != 0 and "Signed in as alice" not in dead.stdout + dead.stderr


def test_plain_logout_ends_only_its_own_session_then_logout_all_ends_the_rest(stack):
    for home in ("one", "two", "three"):
        assert sign_in(stack, home).returncode == 0
    (first,) = tokens_of(stack, "one")
    (second,) = tokens_of(stack, "two")
    (third,) = tokens_of(stack, "three")
    assert ragon(stack, "one", "logout").returncode == 0
    assert not stack["store"].refresh_token_valid(
        first
    )  # revoked at the service, not only forgotten
    assert stack["store"].refresh_token_valid(
        second
    )  # other machines' sessions are untouched by a plain logout
    assert stack["store"].refresh_token_valid(third)
    assert ragon(stack, "two", "logout", "--all").returncode == 0
    assert not stack["store"].refresh_token_valid(second)
    assert not stack["store"].refresh_token_valid(
        third
    )  # --all reached the session of another home


def spoil(node):
    """Marks every access token in a parsed credential file as expired."""
    if isinstance(node, dict):
        for key in list(node):
            if key == "access_token" and isinstance(node[key], str):
                node[key] = "expired"
            else:
                spoil(node[key])


def test_the_launcher_keeps_the_successor_across_two_refreshes(stack):
    assert sign_in(stack, "home").returncode == 0
    (original,) = tokens_of(stack, "home")
    seen = [original]
    for _ in range(2):
        for file in (stack["tmp"] / "home").glob(
            "*.json"
        ):  # an expired access token makes the next call refresh
            text = file.read_text()
            data = json.loads(text)

            spoil(data)
            file.write_text(json.dumps(data))
        assert ragon(stack, "home", "login", "status").returncode == 0
        (now,) = tokens_of(stack, "home")
        assert now not in seen  # the rotated successor was kept
        seen.append(now)
    assert stack["store"].refresh_token_valid(seen[-1])
    assert ragon(stack, "home", "login", "status").returncode == 0
