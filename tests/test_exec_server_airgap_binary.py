"""`ragon exec-server --remote URL` at `/airgapped on` in the built `ragon` (ragon-rs/src/exec_server.rs).

A listener on a free loopback port stands in for the registry and counts the connections that reach it.
`0.0.0.0` names it by an address this machine can reach and that is not one of the user's own network,
so the same command line shows both sides: at `off` the registration arrives, at `on` nothing does and
the message says why. Codex takes only `https` for such an address; the TLS greeting is answered by
closing the connection, which is enough to see that a request was on its way.

The tests skip without a binary (`RAGON_BIN` names one that is not installed yet); with
`RAGON_RELEASE_GATE=1` a missing one fails instead.
"""

import base64
import json
import os
import socket
import subprocess
import sys
import threading
import time
from pathlib import Path

import pytest

from dreamference.runner.codex_branded_builder import CodexBrandedBuilder
from tests.built_ragon import built_here

RAGON = os.environ.get("RAGON_BIN") or str(CodexBrandedBuilder.executable_path())
OUTSIDE = "0.0.0.0"
OWN = "127.0.0.1"
DIRECT = ("--remote-transport", "direct", "--aws-sigv4")
RELAY = ()

pytestmark = [
    pytest.mark.installed_binary,
    built_here(RAGON),
    pytest.mark.skipif(sys.platform == "win32", reason="Windows does not connect to 0.0.0.0"),
    pytest.mark.skipif(
        os.environ.get("RAGON_RELEASE_GATE") != "1" and not Path(RAGON).exists(),
        reason="no built ragon",
    ),
]


@pytest.fixture
def registry():
    """The port of a registry that hangs up, and the first bytes of every connection it got."""
    greetings: list[bytes] = []
    listener = socket.create_server((OWN, 0))

    def answer():
        while True:
            try:
                connection, _ = listener.accept()
            except OSError:
                return
            with connection:
                connection.settimeout(5)
                try:
                    greetings.append(connection.recv(1))
                except OSError:
                    greetings.append(b"")

    threading.Thread(target=answer, daemon=True).start()
    yield listener.getsockname()[1], greetings
    listener.close()


def sign_in(home):
    """A made-up sign-in: without one the relay transport stops before it asks a registry elsewhere."""

    def part(value):
        return base64.urlsafe_b64encode(json.dumps(value).encode()).decode().rstrip("=")

    claims = {
        "email": "user@example.com",
        "exp": int(time.time()) + 86400,
        "https://api.openai.com/auth": {"chatgpt_account_id": "a", "chatgpt_plan_type": "pro"},
    }
    token = f"{part({'alg': 'none'})}.{part(claims)}.{part('x')}"
    tokens = {
        "id_token": token,
        "access_token": token,
        "refresh_token": "fixture-refresh",
        "account_id": "a",
    }
    now = time.strftime("%Y-%m-%dT%H:%M:%SZ", time.gmtime())
    auth = {"auth_mode": "chatgpt", "tokens": tokens, "last_refresh": now}
    (home / "auth.json").write_text(json.dumps(auth), encoding="utf-8")


def register(home, port, host, level, transport):
    """The end of one `exec-server --remote` run: its exit code (None: still running) and its messages."""
    (home / "config.toml").write_text("[features]\nremote_sessions = true\n", encoding="utf-8")
    sign_in(home)
    env = {
        "HOME": str(home),
        "CODEX_HOME": str(home),
        "PATH": os.environ["PATH"],
        "DREAMFERENCE_RAGON_AIRGAPPED": level,
        # No node of the local network is looked for.
        "DREAMFERENCE_VLLM_HOST": "http://127.0.0.1:9",
        "DREAMFERENCE_CONFIG_PATH": str(home / "none.toml"),
        "AWS_ACCESS_KEY_ID": "fixture-key",
        "AWS_SECRET_ACCESS_KEY": "fixture-secret",
        "AWS_REGION": "us-east-1",
        "AWS_EC2_METADATA_DISABLED": "true",
    }
    if transport == RELAY and host == OWN:
        # A key of the caller's own: the saved sign-in goes only to a paired primary (#2419).
        env["CODEX_API_KEY"] = "fixture-key"
    args = [RAGON, "exec-server", "--remote", f"https://{host}:{port}", "--environment-id", "e"]
    process = subprocess.Popen(
        [*args, *transport],
        cwd=home,
        env=env,
        stdin=subprocess.DEVNULL,
        stdout=subprocess.DEVNULL,
        stderr=subprocess.PIPE,
        text=True,
    )
    try:
        _, said = process.communicate(timeout=20)
        return process.returncode, said
    except subprocess.TimeoutExpired:
        # A registration that was refused may be tried again until the process ends.
        process.kill()
        return None, process.communicate()[1]


@pytest.mark.parametrize("transport", [DIRECT, RELAY], ids=["direct", "relay"])
def test_at_on_no_request_reaches_an_outside_registry(tmp_path, registry, transport):
    port, greetings = registry
    code, said = register(tmp_path, port, OUTSIDE, "on", transport)
    assert code not in (0, None), said
    assert "exec-server not started: airgapped is on (DREAMFERENCE_RAGON_AIRGAPPED)" in said
    assert "0.0.0.0 is not on your own network" in said
    assert greetings == []


@pytest.mark.parametrize(
    ("host", "level", "transport"),
    [(OUTSIDE, "off", DIRECT), (OWN, "on", DIRECT), (OWN, "on", RELAY)],
    ids=["outside-off-direct", "own-on-direct", "own-on-relay"],
)
def test_the_same_registration_arrives_at_off_and_from_the_own_network_at_on(
    tmp_path, registry, host, level, transport
):
    port, greetings = registry
    _, said = register(tmp_path, port, host, level, transport)
    assert greetings and set(greetings) == {b"\x16"}, said  # the start of a TLS greeting
    assert "airgapped is on" not in said


def test_at_off_the_saved_sign_in_is_not_sent_to_an_unpaired_registry(tmp_path, registry):
    port, greetings = registry
    code, said = register(tmp_path, port, OUTSIDE, "off", RELAY)
    assert code not in (0, None), said
    assert "the saved sign-in is sent only to a primary this computer is paired with" in said
    assert "airgapped is on" not in said
    assert greetings == []
