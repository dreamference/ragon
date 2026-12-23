"""The gate's credential check (specs/DREAMFERENCE_AUTH.md §10): every row of the table, both modes."""

import asyncio
import json
import os
import re
import subprocess
import threading
import urllib.error
import urllib.request
from http.server import BaseHTTPRequestHandler, ThreadingHTTPServer
from pathlib import Path

import pytest
from test_remote_control_t15 import Controller

from dreamference.vllm_server.model_gate import ModelGate
from dreamference.vllm_server.model_gate_auth import (
    CACHE_TTL_S,
    INVALID_BODY,
    ModelGateAuth,
)
from dreamference.vllm_server.model_gate_compat import ModelGateCompat
from dreamference.vllm_server.model_gate_router import WsLink
from dreamference.vllm_server.model_gate_service import MANAGED_BUNDLE_PATH, ModelGateService

PASSWORD = "pw-alice-1"
INVALID_BYTES = (
    b'{"error": {"message": "Incorrect API key provided.", "type": "invalid_request_error", '
    b'"param": null, "code": "invalid_api_key"}}'
)
SIGN_IN_BYTES = (
    b'{"error": {"message": "Sign in with ragon login.", "type": "invalid_request_error", '
    b'"param": null, "code": "invalid_api_key"}}'
)


class Engine(BaseHTTPRequestHandler):
    """A stand-in engine: streams two chunks, the second after `release` is set."""

    protocol_version = "HTTP/1.1"
    seen: list = []  # noqa: RUF012
    scopes: list[str | None] = []  # noqa: RUF012
    release = threading.Event()

    def log_message(self, *args):
        pass

    def do_POST(self):
        self.rfile.read(int(self.headers.get("Content-Length", 0)))
        Engine.seen.append(self.path)
        Engine.scopes.append(self.headers.get("X-Ragon-Share-Scope"))
        self.send_response(200)
        self.send_header("Content-Type", "text/event-stream")
        self.send_header("Connection", "close")
        self.end_headers()
        self.wfile.write(b"data: one\n\n")
        self.wfile.flush()
        Engine.release.wait(10)
        self.wfile.write(b"data: two\n\n")

    do_GET = do_POST  # noqa: N815 - the handler's own name


@pytest.fixture
def live(tmp_path, monkeypatch):
    from dreamference.accounts import AccountsService, AccountsStore

    lines: list[str] = []
    monkeypatch.setattr(ModelGateService, "log", classmethod(lambda cls, line: lines.append(line)))
    Engine.seen = []
    Engine.scopes = []
    Engine.release = threading.Event()
    engine = ThreadingHTTPServer(("127.0.0.1", 0), Engine)
    threading.Thread(target=engine.serve_forever, daemon=True).start()
    store = AccountsStore(tmp_path / "a" / "accounts.db", primary_name="box", audit_sink=[].append)
    oauth = AccountsService.build(store)
    accounts = AccountsService.server(oauth, port=0)
    threading.Thread(target=accounts.serve_forever, daemon=True).start()
    state = tmp_path / "gate"
    state.mkdir()
    loop = asyncio.new_event_loop()
    service = ModelGateService(
        ("127.0.0.1", 0),
        ("127.0.0.1", engine.server_address[1]),
        str(state),
        accounts=("127.0.0.1", accounts.server_address[1]),
    )
    port = loop.run_until_complete(service.start())
    thread = threading.Thread(target=loop.run_forever, daemon=True)
    thread.start()
    yield {
        "port": port,
        "state": state,
        "store": store,
        "oauth": oauth,
        "service": service,
        "lines": lines,
    }
    Engine.release.set()
    loop.call_soon_threadsafe(service.server.close)
    loop.call_soon_threadsafe(loop.stop)
    thread.join(10)
    for server in (accounts, engine):
        server.shutdown()
        server.server_close()


def sign_in(live, username="t-alice"):
    """The new account's tokens, as `POST /ragon/v1/users` answers them."""
    body = json.dumps({"username": username, "password": PASSWORD, "client_id": "c"}).encode()
    request = urllib.request.Request(
        f"http://127.0.0.1:{live['port']}/ragon/v1/users",
        data=body,
        method="POST",
        headers={"Content-Type": "application/json"},
    )
    with urllib.request.urlopen(request, timeout=10) as response:
        return json.loads(response.read())


def revoke_token(live, tokens):
    body = json.dumps({"token": tokens["refresh_token"], "client_id": "c"}).encode()
    request = urllib.request.Request(
        f"http://127.0.0.1:{live['port']}/oauth/revoke",
        data=body,
        method="POST",
        headers={"Content-Type": "application/json"},
    )
    urllib.request.urlopen(request, timeout=10).read()


def call(live, headers=None, path="/v1/chat/completions", method="POST", read=True):
    request = urllib.request.Request(
        f"http://127.0.0.1:{live['port']}{path}",
        data=b"{}" if method == "POST" else None,
        method=method,
        headers=headers or {},
    )
    Engine.release.set()
    try:
        with urllib.request.urlopen(request, timeout=10) as response:
            return response.status, response.read() if read else b"", dict(response.headers)
    except urllib.error.HTTPError as error:
        return error.code, error.read(), dict(error.headers)


def enforce(live, value):
    (live["state"] / "auth.json").write_text(json.dumps({"enforce": value}), encoding="utf-8")
    live["service"].auth.cache.clear()


def assert_invalid(result):
    status, body, headers = result
    assert status == 401
    assert body == INVALID_BYTES
    assert headers["WWW-Authenticate"] == 'Bearer realm="ragon"'


def managed_config(live):
    tokens = sign_in(live)
    user_id = live["store"].user_by_name("t-alice")["user_id"]
    directory = live["state"] / "managed-config"
    directory.mkdir()
    contents = "check_for_update_on_startup = false\n"
    (directory / f"{user_id}.toml").write_text(contents, encoding="utf-8")
    return {"Authorization": f"Bearer {tokens['access_token']}"}, user_id, contents


def set_remote_sessions(live, monkeypatch, enabled):
    settings = Path.home() / ".config" / "dreamference" / "config.toml"
    settings.parent.mkdir(parents=True, exist_ok=True)
    if enabled is not None:
        settings.write_text(
            f"[features]\nremote_sessions = {json.dumps(enabled)}\n", encoding="utf-8"
        )
    monkeypatch.setattr("dreamference.vllm_server.model_gate.GATE_DIR", live["state"])
    ModelGate.write_auth_settings()


def test_managed_config_bundle_is_scoped_to_the_signed_in_account(live, monkeypatch):
    bearer, user_id, contents = managed_config(live)
    set_remote_sessions(live, monkeypatch, True)

    status, payload, headers = call(live, bearer, path=MANAGED_BUNDLE_PATH, method="GET")
    assert status == 200
    expected = {"id": user_id, "name": "Managed configuration", "contents": contents}
    assert json.loads(payload) == {"config_toml": {"enterprise_managed": [expected]}}
    assert headers["Cache-Control"] == "private, no-store"

    live["store"].create_user("t-unmanaged", PASSWORD)
    login_status, _, tokens = live["oauth"].password_grant(
        {"username": "t-unmanaged", "password": PASSWORD, "client_id": "c"},
    )
    assert login_status == 200
    unmanaged = {"Authorization": f"Bearer {tokens['access_token']}"}
    status, payload, _ = call(live, unmanaged, path=MANAGED_BUNDLE_PATH, method="GET")
    assert (status, json.loads(payload)) == (200, {})
    assert_invalid(
        call(
            live,
            {**unmanaged, "ChatGPT-Account-ID": user_id},
            path=MANAGED_BUNDLE_PATH,
            method="GET",
        )
    )
    key = live["store"].mint_key("t-alice")
    assert_invalid(call(live, {"api-key": key}, path=MANAGED_BUNDLE_PATH, method="GET"))
    assert_invalid(call(live, path=MANAGED_BUNDLE_PATH, method="GET"))
    assert Engine.seen == []


def test_managed_config_bundle_is_off_by_default_and_when_disabled(live, monkeypatch):
    bearer, _, _ = managed_config(live)
    expected = ModelGateCompat.backend(MANAGED_BUNDLE_PATH)
    for enabled in (None, False):
        set_remote_sessions(live, monkeypatch, enabled)
        status, payload, _ = call(live, bearer, path=MANAGED_BUNDLE_PATH, method="GET")
        assert (status, json.loads(payload)) == expected


@pytest.mark.parametrize("mode", [False, True])
def test_a_valid_token_and_a_valid_key_are_served_with_the_user_logged(live, mode):
    enforce(live, mode)
    tokens = sign_in(live)
    key = live["store"].mint_key("t-alice")
    assert call(live, {"Authorization": f"Bearer {tokens['access_token']}"})[0] == 200
    assert call(live, {"Authorization": f"Bearer {key}"})[0] == 200
    assert call(live, {"api-key": key})[0] == 200
    assert sum("request user=t-alice" in line for line in live["lines"]) == 3


def test_recreated_account_gets_a_new_scope_for_the_same_repository(live):
    store = live["store"]
    store.create_user("fixture-admin", PASSWORD)
    name = "fixture-user"

    def account_scope():
        token = sign_in(live, name)["access_token"]
        key = store.mint_key(name)
        for credential in (token, key):
            headers = {"Authorization": f"Bearer {credential}", "X-Ragon-Share-Scope": "repo"}
            assert call(live, headers)[0] == 200
        token_scope, key_scope = Engine.scopes[-2:]
        assert token_scope and token_scope == key_scope
        return token_scope

    original = account_scope()
    store.remove_user(name)
    assert account_scope() != original


@pytest.mark.parametrize("subject", [None, "", " ", 42, "a\0b"])
def test_userinfo_without_a_valid_subject_cannot_supply_a_cache_scope(tmp_path, subject):
    auth = ModelGateAuth(str(tmp_path), ("accounts.invalid", 1))

    async def fetch(_target, _bearer):
        info = {"preferred_username": "fixture-user"}
        if subject is not None:
            info["sub"] = subject
        return 200, info

    auth.fetch = fetch
    result = asyncio.run(auth.check_credential("sk-ragon-fixture", []))
    assert result.get("status") == 401


def test_no_credential_is_served_logged_and_counted_when_not_enforcing(live):
    enforce(live, False)
    status, body, _ = call(live, {"User-Agent": "curl/8.0"})
    assert status == 200
    assert body.startswith(b"data: one")
    call(live, {"originator": "ragon"})
    call(live, {"User-Agent": "curl/8.0"})
    assert any("request user=- kind=curl" in line for line in live["lines"])
    counts = live["service"].auth.unauthenticated
    assert sorted(counts.values()) == [1, 2]
    assert {key[1] for key in counts} == {"curl", "ragon"}


def test_no_credential_is_refused_when_enforcing_with_the_sign_in_message(live):
    enforce(live, True)
    status, body, headers = call(live)
    assert (status, body) == (401, SIGN_IN_BYTES)
    assert headers["WWW-Authenticate"] == 'Bearer realm="ragon"'
    assert Engine.seen == []


@pytest.mark.parametrize("mode", [False, True])
def test_a_garbage_or_revoked_credential_is_401_in_both_modes(live, mode):
    enforce(live, mode)
    assert_invalid(call(live, {"Authorization": "Bearer not-a-token"}))
    assert_invalid(call(live, {"Authorization": "Bearer sk-ragon-nope"}))
    assert_invalid(call(live, {"api-key": "sk-ragon-nope"}))
    tokens = sign_in(live)
    revoke_token(live, tokens)
    assert_invalid(call(live, {"Authorization": f"Bearer {tokens['access_token']}"}))
    assert Engine.seen == []


@pytest.mark.parametrize("mode", [False, True])
def test_an_account_header_that_does_not_match_the_token_is_401_and_a_key_ignores_it(live, mode):
    enforce(live, mode)
    tokens = sign_in(live)
    bearer = {"Authorization": f"Bearer {tokens['access_token']}"}
    claims = json.loads(ModelGateAuth.b64url_decode(tokens["access_token"].split(".")[1]))
    account = claims["https://api.openai.com/auth"]["chatgpt_account_id"]
    org = claims["https://ragon.dev/auth"]["org"]
    assert call(live, {**bearer, "ChatGPT-Account-ID": account})[0] == 200
    assert call(live, {**bearer, "OpenAI-Organization": org, "OpenAI-Project": "p"})[0] == 200
    assert_invalid(call(live, {**bearer, "ChatGPT-Account-ID": "someone-else"}))
    assert_invalid(call(live, {**bearer, "OpenAI-Organization": "other-node"}))
    key = live["store"].mint_key("t-alice")
    odd = {"ChatGPT-Account-ID": "x", "OpenAI-Organization": "y"}
    assert call(live, {"Authorization": f"Bearer {key}", **odd})[0] == 200


@pytest.mark.parametrize("mode", [False, True])
def test_a_credential_in_the_url_is_401_and_never_logged(live, mode):
    enforce(live, mode)
    live["store"].create_user("t-alice", PASSWORD)
    key = live["store"].mint_key("t-alice")
    for query in (f"api_key={key}", f"x=1&access_token={key}", f"api-key={key}"):
        assert_invalid(call(live, path=f"/v1/chat/completions?{query}"))
    assert key not in " ".join(live["lines"])
    assert Engine.seen == []


@pytest.mark.parametrize("mode", [False, True])
def test_the_open_routes_need_no_credential(live, mode):
    enforce(live, mode)
    assert call(live, path="/v1/models", method="GET")[0] == 200
    assert call(live, path="/health", method="GET")[0] == 200


def test_the_open_route_status_and_a_url_credential_on_the_model_list(live):
    enforce(live, True)
    assert call(live, path="/v1/models?limit=1", method="GET")[0] == 200


def test_a_secondary_with_the_primary_unreachable_refuses_an_uncached_credential(live):
    tokens = sign_in(live)
    bearer = {"Authorization": f"Bearer {tokens['access_token']}"}
    assert call(live, bearer)[0] == 200  # cached for 60 s
    live["service"].auth.accounts = ("127.0.0.1", 1)
    live["service"].auth.jwks = None
    assert call(live, bearer)[0] == 200  # still cached
    status, body, _ = call(live, {"Authorization": "Bearer sk-ragon-uncached"})
    assert status == 401
    assert json.loads(body)["error"]["message"] == "authentication server unreachable"


def test_the_cache_is_keyed_by_the_hash_and_lasts_sixty_seconds(live):
    tokens = sign_in(live)
    auth = live["service"].auth
    assert CACHE_TTL_S == 60.0
    call(live, {"Authorization": f"Bearer {tokens['access_token']}"})
    assert len(auth.cache) == 1
    (digest,) = auth.cache
    assert len(digest) == 64
    assert tokens["access_token"] not in digest


def test_a_revocation_in_the_middle_of_a_response_lets_it_finish(live):
    tokens = sign_in(live)
    request = urllib.request.Request(
        f"http://127.0.0.1:{live['port']}/v1/chat/completions",
        data=b"{}",
        method="POST",
        headers={"Authorization": f"Bearer {tokens['access_token']}"},
    )
    with urllib.request.urlopen(request, timeout=10) as response:
        assert response.readline() == b"data: one\n"
        response.readline()
        revoke_token(live, tokens)
        Engine.release.set()
        assert response.read() == b"data: two\n\n"


def test_the_helpers_read_the_carriers_and_the_client_kind():
    credential = ModelGateAuth.credential
    assert credential([(b"authorization", b"Bearer abc")]) == "abc"
    assert credential([(b"api-key", b"k")]) == "k"
    assert credential([]) is None
    assert credential([(b"authorization", b"Basic zzz")]) == "Basic zzz"
    assert ModelGateAuth.client_kind([(b"originator", b"ragon_cli")]) == "ragon_cli"
    assert ModelGateAuth.client_kind([(b"user-agent", b"curl/8.0 x")]) == "curl"
    assert ModelGateAuth.client_kind([]) == "unknown"
    assert not ModelGateAuth.gated("GET", "/v1/models")
    assert not ModelGateAuth.gated("POST", "/health")
    assert ModelGateAuth.gated("POST", "/v1/responses")
    assert json.dumps(INVALID_BODY).encode() == INVALID_BYTES


def test_a_forged_or_expired_jwt_is_refused_locally():
    import tempfile
    from pathlib import Path

    from dreamference.accounts import AccountsJwt

    with tempfile.TemporaryDirectory() as folder:
        signer = AccountsJwt(Path(folder) / "k.pem", "https://box.local:8000", "n", "box")
        other = AccountsJwt(Path(folder) / "o.pem", "https://box.local:8000", "n", "box")
        user = {"user_id": "u", "username": "t-alice", "role": "user"}
        good = signer.sign(signer.claims(user, "c", 1, "m"))
        jwks = signer.jwks()
        verify = ModelGateAuth.verify_jwt
        assert verify(good, jwks, "https://box.local:8000") is not None
        assert verify(good, jwks, "https://elsewhere:8000") is None
        assert verify(good, other.jwks(), "https://box.local:8000") is None
        assert verify(good, jwks, "https://box.local:8000", now=10**11) is None
        head, claims, signature = good.split(".")
        assert verify(f"{head}.{claims}", jwks, "https://box.local:8000") is None
        assert (
            verify(f"{head}.{claims}.{signature[:-4]}AAAA", jwks, "https://box.local:8000") is None
        )


def test_model_gate_auth_verify_jwt_skips_jwks_without_a_matching_rsa_key():
    import tempfile
    from pathlib import Path

    from dreamference.accounts import AccountsJwt

    with tempfile.TemporaryDirectory() as folder:
        signer = AccountsJwt(Path(folder) / "k.pem", "https://box.local:8000", "n", "box")
        user = {"user_id": "u", "username": "t-alice", "role": "user"}
        token = signer.sign(signer.claims(user, "c", 1, "m"))
        verify = ModelGateAuth.verify_jwt
        assert (
            verify(
                token,
                {"keys": [{"kty": "oct"}, "not-a-jwk", {"kty": "RSA"}]},
                "https://box.local:8000",
            )
            is None
        )
        assert verify(token, {"keys": []}, "https://box.local:8000") is None
        assert verify(token, {}, "https://box.local:8000") is None


def test_model_gate_auth_url_has_credential_flags_only_credential_names_in_the_query():
    has_credential = ModelGateAuth.url_has_credential
    assert has_credential(b"GET /v1/chat/completions?api_key=secret HTTP/1.1\r\nHost: gate\r\n\r\n")
    assert has_credential(
        b"GET /v1/chat/completions?x=1&access_token=secret HTTP/1.1\r\nHost: gate\r\n\r\n"
    )
    assert has_credential(b"GET /v1/chat/completions?API-KEY=secret HTTP/1.1\r\nHost: gate\r\n\r\n")
    assert not has_credential(b"GET /v1/chat/completions?x=1&y=2 HTTP/1.1\r\nHost: gate\r\n\r\n")
    assert not has_credential(b"GET /v1/chat/completions?q=api_key HTTP/1.1\r\nHost: gate\r\n\r\n")
    assert not has_credential(b"GET /v1/chat/completions HTTP/1.1\r\nHost: gate\r\n\r\n")
    assert not has_credential(b"GARBAGE\r\nHost: gate\r\n\r\n")


def _managed_client_env(home, port):
    """Keep the candidate's launcher and storage inside the disposable fixture."""
    env = {
        key: os.environ[key]
        for key in ("PATH", "SYSTEMROOT", "WINDIR", "TMP", "TEMP")
        if key in os.environ
    }
    return {
        **env,
        "HOME": str(home),
        "USERPROFILE": str(home),
        "XDG_CONFIG_HOME": str(home / ".config"),
        "XDG_DATA_HOME": str(home / ".local" / "share"),
        "CODEX_HOME": str(home / ".ragon"),
        "DREAMFERENCE_VLLM_HOST": f"http://127.0.0.1:{port}",
        "NO_COLOR": "1",
    }


async def _candidate_listener_port(stderr):
    """Read the actual port from the candidate's WebSocket startup banner."""
    while line := await stderr.readline():
        if address := re.search(rb"listening on: ws://127\.0\.0\.1:(\d+)", line):
            return int(address[1])
    pytest.fail("Candidate exited without starting a remote listener")


async def _read_remote_config(binary, env, cwd):
    """Start the packaged launcher and inspect the effective config over its WebSocket."""
    process = await asyncio.create_subprocess_exec(
        binary,
        "app-server",
        "--strict-config",
        "--listen",
        "ws://127.0.0.1:0",
        cwd=cwd,
        env=env,
        stdin=asyncio.subprocess.DEVNULL,
        stdout=asyncio.subprocess.DEVNULL,
        stderr=asyncio.subprocess.PIPE,
    )
    writer = None
    try:
        assert process.stderr is not None
        port = await asyncio.wait_for(_candidate_listener_port(process.stderr), 45)
        reader, writer = await asyncio.open_connection("127.0.0.1", port)
        writer.write(
            (
                f"GET / HTTP/1.1\r\nHost: 127.0.0.1:{port}\r\n"
                "Upgrade: websocket\r\nConnection: Upgrade\r\n"
                "Sec-WebSocket-Version: 13\r\n"
                "Sec-WebSocket-Key: dGhlIHNhbXBsZSBub25jZQ==\r\n\r\n"
            ).encode()
        )
        await writer.drain()
        head = await asyncio.wait_for(reader.readuntil(b"\r\n\r\n"), 5)
        assert head.startswith(b"HTTP/1.1 101 "), head
        link = WsLink(reader, writer, server_side=False)
        controller = Controller(link, writer)
        response = await controller.call(
            "initialize",
            {
                "clientInfo": {"name": "managed-config-test", "version": "0"},
                "capabilities": {"experimentalApi": True},
            },
        )
        assert "result" in response, response
        await link.send({"method": "initialized"})
        return await controller.call("config/read", {"includeLayers": True})
    finally:
        if writer is not None:
            writer.close()
        if process.returncode is None:
            process.kill()
        await process.wait()


@pytest.mark.skipif(
    "RAGON_MANAGED_CONFIG_TEST_BIN" not in os.environ, reason="requires the freshly built candidate"
)
def test_managed_config_changes_on_remote_session_restart(live, tmp_path, monkeypatch):
    """Exercise the actual startup loader with signed-in accounts and the same gate."""
    binary = Path(os.environ["RAGON_MANAGED_CONFIG_TEST_BIN"]).resolve(strict=True)
    managed_id = live["store"].create_user("t-managed", PASSWORD)["user_id"]
    live["store"].create_user("t-unmanaged", PASSWORD)
    assignments = live["state"] / "managed-config"
    assignments.mkdir()
    assignment = assignments / f"{managed_id}.toml"
    assignment.write_text('model_verbosity = "low"\n', encoding="utf-8")

    def models(engine):
        body = b'{"object":"list","data":[{"id":"fixture","max_model_len":32768}]}'
        engine.send_response(200)
        engine.send_header("Content-Type", "application/json")
        engine.send_header("Content-Length", str(len(body)))
        engine.end_headers()
        engine.wfile.write(body)

    monkeypatch.setattr(Engine, "do_GET", models)
    sessions = {}
    for username in ("t-managed", "t-unmanaged"):
        home = tmp_path / username
        (home / ".ragon").mkdir(parents=True)
        env = _managed_client_env(home, live["port"])
        result = subprocess.run(
            [binary, "login", "--username", username, "--password-stdin"],
            input=f"{PASSWORD}\n",
            text=True,
            capture_output=True,
            check=False,
            cwd=tmp_path,
            env=env,
            timeout=30,
        )
        assert result.returncode == 0, f"Disposable account login failed: {result.returncode}"
        sessions[username] = env

    def read(username):
        return asyncio.run(_read_remote_config(binary, sessions[username], tmp_path))

    set_remote_sessions(live, monkeypatch, True)
    managed = read("t-managed")
    assert managed["result"]["config"]["model_verbosity"] == "low"
    assert managed["result"]["origins"]["model_verbosity"]["name"]["type"] == "enterpriseManaged"

    unmanaged = read("t-unmanaged")
    assert unmanaged["result"]["config"].get("model_verbosity") is None
    assert "model_verbosity" not in unmanaged["result"]["origins"]

    assignment.write_text('model_verbosity = "high"\n', encoding="utf-8")
    restarted = read("t-managed")
    assert restarted["result"]["config"]["model_verbosity"] == "high"

    set_remote_sessions(live, monkeypatch, False)
    disabled = read("t-managed")
    assert disabled["result"]["config"].get("model_verbosity") is None
    assert "model_verbosity" not in disabled["result"]["origins"]
