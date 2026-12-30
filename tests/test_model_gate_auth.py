"""The gate's credential check (specs/DREAMFERENCE_AUTH.md §10): every row of the table, both modes."""

import asyncio
import gc
import http.client
import json
import os
import socket
import sqlite3
import sys
import threading
import time
import types
import urllib.error
import urllib.request
from contextlib import ExitStack
from http.server import BaseHTTPRequestHandler, ThreadingHTTPServer
from pathlib import Path
from unittest.mock import AsyncMock, Mock

import pytest
from test_model_gate import stop_gate
from test_night_shift_judge_through_gate import gate as judge_gate  # noqa: F401

from dreamference.cli.dreamference_cli_controller import DreamferenceCLIController
from dreamference.node.node_settings import NodeSettings
from dreamference.node.service_key import ServiceKey
from dreamference.vllm_server import model_gate, model_gate_auth
from dreamference.vllm_server.model_gate import ModelGate
from dreamference.vllm_server.model_gate_auth import (
    CACHE_TTL_S,
    INVALID_BODY,
    ModelGateAuth,
)
from dreamference.vllm_server.model_gate_compat import ModelGateCompat
from dreamference.vllm_server.model_gate_managed import BUNDLE_PATH
from dreamference.vllm_server.model_gate_service import (
    CA_PATH,
    HEALTH_PATHS,
    INFO_PATH,
    PROBE_PATH,
    READ_ONLY_PATHS,
    VERSION_PATH,
    ModelGateService,
)
from dreamference.vllm_server.vllm_server_manager import VLLMServerManager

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
    targets: list[str] = []  # noqa: RUF012 - as sent; `path` has leading slashes folded
    scopes: list[str | None] = []  # noqa: RUF012
    release = threading.Event()
    tail = b""  # sent after the two chunks: a test's `usage` event

    def log_message(self, *args):
        pass

    def do_POST(self):
        self.rfile.read(int(self.headers.get("Content-Length", 0)))
        Engine.seen.append(self.path)
        Engine.targets.append(self.requestline.split(" ")[1])
        Engine.scopes.append(self.headers.get("X-Ragon-Share-Scope"))
        self.send_response(200)
        self.send_header("Content-Type", "text/event-stream")
        self.send_header("Connection", "close")
        self.end_headers()
        self.wfile.write(b"data: one\n\n")
        self.wfile.flush()
        Engine.release.wait(10)
        self.wfile.write(b"data: two\n\n" + Engine.tail)

    do_GET = do_POST  # noqa: N815 - the handler's own name


@pytest.fixture
def live(tmp_path, monkeypatch, request):
    from dreamference.accounts import AccountsService, AccountsStore
    from dreamference.vllm_server.model_gate_tls import ModelGateTls

    tls = getattr(request, "param", None) == "tls"
    if tls:
        monkeypatch.setattr(ModelGateTls, "names", lambda: ["gate.test", "localhost"])
    lines: list[str] = []
    monkeypatch.setattr(ModelGateService, "log", classmethod(lambda cls, line: lines.append(line)))
    Engine.seen = []
    Engine.targets = []
    Engine.scopes = []
    Engine.release = threading.Event()
    Engine.tail = b""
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
        tls_dir=str(ModelGateTls.ensure()) if tls else None,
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
    stop_gate(loop, thread, service)
    for server in (accounts, engine):
        server.shutdown()
        server.server_close()


@pytest.mark.parametrize("fixture", ["live", "judge_gate", "smoke_node"])
def test_gate_teardown_drains_an_unfinished_request(fixture, request, monkeypatch, tmp_path):
    started = threading.Event()
    handlers = []
    handle = ModelGateService.handle

    async def record_handler(service, reader, writer):
        handlers.append(asyncio.current_task())
        started.set()
        await handle(service, reader, writer)

    monkeypatch.setattr(ModelGateService, "handle", record_handler)

    def check_teardown():
        if started.is_set():
            (handler,) = handlers
            assert handler.done(), "gate teardown left a request pending"
            assert handler.get_loop().is_closed(), "gate teardown left its event loop open"

    # Keep the client connected until after the fixture and the teardown check.
    clients = ExitStack()
    request.addfinalizer(clients.close)
    request.addfinalizer(check_teardown)
    if fixture == "smoke_node":
        monkeypatch.syspath_prepend(str(Path(__file__).parent / "fixtures"))
        from smoke_node import Node

        node = Node(tmp_path, [], {})
        request.addfinalizer(node.stop)
        port = node.service.server.sockets[0].getsockname()[1]
    else:
        gate = request.getfixturevalue(fixture)
        port = gate["service"].server.sockets[0].getsockname()[1]

    client = clients.enter_context(socket.create_connection(("127.0.0.1", port), timeout=10))
    client.sendall(b"GET /healthz HTTP/1.1\r\n")
    assert started.wait(10), "the gate did not start a handler for the partial request"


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
    (directory / f"{user_id}.toml").write_text(contents, encoding="utf-8", newline="\n")
    return {"Authorization": f"Bearer {tokens['access_token']}"}, user_id, contents


def set_remote_sessions(live, monkeypatch, enabled):
    """Stages the switch from the primary's own configuration; the node settings say the reverse."""
    home = live["state"].parent / "codex-home"
    home.mkdir(exist_ok=True)
    if enabled is not None:
        (home / "config.toml").write_text(f"[features]\nremote_sessions = {json.dumps(enabled)}\n")
    settings = Path.home() / ".config" / "dreamference" / "config.toml"
    settings.parent.mkdir(parents=True, exist_ok=True)
    settings.write_text(f"[features]\nremote_sessions = {json.dumps(not enabled)}\n")
    monkeypatch.setenv("CODEX_HOME", str(home))
    monkeypatch.setattr("dreamference.vllm_server.model_gate.GATE_DIR", live["state"])
    ModelGate.write_auth_settings()
    ModelGate.write_remote_session_features()


def test_managed_config_bundle_is_scoped_to_the_signed_in_account(live, monkeypatch):
    bearer, user_id, contents = managed_config(live)
    set_remote_sessions(live, monkeypatch, True)

    status, payload, headers = call(live, bearer, path=BUNDLE_PATH, method="GET")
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
    status, payload, _ = call(live, unmanaged, path=BUNDLE_PATH, method="GET")
    assert (status, json.loads(payload)) == (200, {})
    assert_invalid(
        call(
            live,
            {**unmanaged, "ChatGPT-Account-ID": user_id},
            path=BUNDLE_PATH,
            method="GET",
        )
    )
    key = live["store"].mint_key("t-alice")
    assert_invalid(call(live, {"api-key": key}, path=BUNDLE_PATH, method="GET"))
    assert_invalid(call(live, path=BUNDLE_PATH, method="GET"))
    assert Engine.seen == []


def test_managed_config_bundle_is_off_by_default_and_when_disabled(live, monkeypatch):
    bearer, _, _ = managed_config(live)
    expected = ModelGateCompat.backend(BUNDLE_PATH)
    for enabled in (None, False):
        set_remote_sessions(live, monkeypatch, enabled)
        status, payload, _ = call(live, bearer, path=BUNDLE_PATH, method="GET")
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


async def call_usage_gate(gate, key, identity, *, error=False, reply_bytes=None, blocked=None):
    finished = asyncio.Event()

    async def handle(reader, writer):
        if blocked is not None:
            drain = writer.drain
            first_drain = True

            async def block_body_drain():
                nonlocal first_drain
                if first_drain:
                    first_drain = False
                    await drain()
                else:
                    blocked.set()
                    await asyncio.Future()

            writer.drain = block_body_drain
        try:
            await gate.handle(reader, writer)
        finally:
            finished.set()

    async with await asyncio.start_server(handle, "127.0.0.1", 0) as listener:
        port = listener.sockets[0].getsockname()[1]
        reader, writer = await asyncio.open_connection("127.0.0.1", port)
        headers = (
            "POST /v1/chat/completions HTTP/1.1\r\n"
            "Host: localhost\r\nContent-Type: application/json\r\nContent-Length: 2\r\n"
            f"Authorization: Bearer {key}\r\nIdempotency-Key: {identity}\r\n"
        )
        writer.write((headers + ("X-Test-Error: yes\r\n" if error else "") + "\r\n{}").encode())
        await writer.drain()
        if reply_bytes is None:
            answer = await reader.read()
        else:
            answer = await reader.readuntil(b"\r\n\r\n") + await reader.readexactly(reply_bytes)
        if blocked is not None:
            await blocked.wait()
            writer.write_eof()
        writer.close()
        await writer.wait_closed()
        await finished.wait()
    assert answer.startswith(b"HTTP/1.1 200"), answer
    body = json.loads(answer.split(b"\r\n\r\n", 1)[1])
    assert ("error" in body) is error
    return body


def raw_usage_totals(state):
    path = state / "runtime" / "raw-usage.sqlite3"
    assert path.is_file(), "the primary did not persist completed usage"
    with sqlite3.connect(path) as db:
        return db.execute(
            "SELECT COUNT(*), SUM(new_input), SUM(cached_input), SUM(output) FROM completions"
        ).fetchone()


def test_primary_counts_each_engine_completion_through_replay_and_restart(live, tmp_path):
    sign_in(live)
    key = live["store"].mint_key("t-alice", "usage")
    accounts = live["service"].auth.accounts
    primary, secondary = tmp_path / "primary", tmp_path / "secondary"
    for state, node in (
        (primary, {"node_id": "one", "primary_id": "one", "secondary": False}),
        (secondary, {"node_id": "two", "primary_id": "one", "secondary": True}),
    ):
        (state / "runtime").mkdir(parents=True)
        (state / "node.json").write_text(json.dumps(node), encoding="utf-8")

    original = "00000000-0000-4000-8000-000000000001"
    fresh = "00000000-0000-4000-8000-000000000002"
    failed = "00000000-0000-4000-8000-000000000003"

    async def scenario():
        calls = 0

        async def engine(reader, writer):
            nonlocal calls
            head = await reader.readuntil(b"\r\n\r\n")
            await reader.readexactly(2)
            calls += 1
            reply = {
                "usage": {
                    "prompt_tokens": 23 if calls == 1 else 31,
                    "prompt_tokens_details": {"cached_tokens": 8},
                    "completion_tokens": 5,
                },
                "choices": [],
            }
            if b"X-Test-Error: yes" in head:
                reply["error"] = {"message": "engine failed"}
            body = json.dumps(reply).encode()
            writer.write(
                f"HTTP/1.1 200 OK\r\nContent-Type: application/json\r\n"
                f"Content-Length: {len(body)}\r\nConnection: close\r\n\r\n".encode()
                + body
            )
            await writer.drain()
            writer.close()
            await writer.wait_closed()

        async with await asyncio.start_server(engine, "127.0.0.1", 0) as backend:
            upstream = ("127.0.0.1", backend.sockets[0].getsockname()[1])

            def gate(state):
                return ModelGateService(("127.0.0.1", 0), upstream, str(state), accounts=accounts)

            first = gate(primary)
            assert first.nodes is None
            await call_usage_gate(first, key, original)
            assert raw_usage_totals(primary) == (1, 15, 8, 5)
            await call_usage_gate(first, key, original)
            assert raw_usage_totals(primary) == (2, 38, 16, 10)

            restarted = gate(primary)
            assert raw_usage_totals(primary) == (2, 38, 16, 10)
            await call_usage_gate(restarted, key, original)
            await call_usage_gate(restarted, key, failed, error=True)
            assert raw_usage_totals(primary) == (3, 61, 24, 15)
            await call_usage_gate(restarted, key, fresh)
            assert raw_usage_totals(primary) == (4, 84, 32, 20)

            await call_usage_gate(gate(secondary), key, original)
            assert not (secondary / "runtime" / "raw-usage.sqlite3").exists()
            assert calls == 6

    asyncio.run(asyncio.wait_for(scenario(), 15))


@pytest.mark.parametrize(
    ("extra_bytes", "block_drain", "output_size"),
    [
        pytest.param(0, False, 0, id="complete"),
        pytest.param(1, False, 0, id="short"),
        pytest.param(None, False, 0, id="close-delimited"),
        pytest.param(0, True, 0, id="blocked-drain"),
        pytest.param(None, True, 0, id="close-delimited-blocked-drain"),
        pytest.param(0, False, 300_000, id="large-reply"),
    ],
)
def test_primary_counts_a_reply_once_when_client_disconnects_first(
    live, tmp_path, extra_bytes, block_drain, output_size
):
    sign_in(live)
    key = live["store"].mint_key("t-alice", "usage")
    state = tmp_path / "primary"
    (state / "runtime").mkdir(parents=True)
    (state / "node.json").write_text(
        json.dumps({"node_id": "one", "primary_id": "one", "secondary": False}), encoding="utf-8"
    )
    reply = {
        "choices": [{"message": {"content": "x" * output_size}}],
        "usage": {"prompt_tokens": 23, "completion_tokens": 5},
    }
    body = json.dumps(reply).encode()

    async def engine(reader, writer):
        try:
            await reader.readuntil(b"\r\n\r\n")
            await reader.readexactly(2)
            length = (
                b""
                if extra_bytes is None
                else f"Content-Length: {len(body) + extra_bytes}\r\n".encode()
            )
            writer.write(
                b"HTTP/1.1 200 OK\r\nContent-Type: application/json\r\n" + length + b"\r\n" + body
            )
            await writer.drain()
            # Hold the response open until the gate closes the engine connection.
            await reader.read()
        finally:
            writer.close()
            await writer.wait_closed()

    async def scenario():
        async with await asyncio.start_server(engine, "127.0.0.1", 0) as backend:
            upstream = ("127.0.0.1", backend.sockets[0].getsockname()[1])
            gate = ModelGateService(
                ("127.0.0.1", 0), upstream, str(state), accounts=live["service"].auth.accounts
            )
            identity = "00000000-0000-4000-8000-000000000001"
            blocked = asyncio.Event() if block_drain else None
            answer = await call_usage_gate(
                gate, key, identity, reply_bytes=len(body), blocked=blocked
            )
            assert answer == reply
            assert raw_usage_totals(state) == (1, 23, 0, 5)  # also of one it left before its end

    asyncio.run(asyncio.wait_for(scenario(), 15))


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


def lists_a_model(self):
    """`Engine.do_GET` of an engine that names its model."""
    body = b'{"data": [{"id": "m"}]}'
    self.send_response(200)
    self.send_header("Content-Length", str(len(body)))
    self.end_headers()
    self.wfile.write(body)


def test_readiness_check_succeeds_with_sign_in_required(live, monkeypatch):
    monkeypatch.setattr(Engine, "do_GET", lists_a_model)
    Engine.release.set()
    name = live["store"].ensure_service_account("0a1b2c3d-0000")["username"]
    ServiceKey.write(live["store"].mint_key(name, "node"))
    manager = VLLMServerManager(f"http://127.0.0.1:{live['port']}")
    enforce(live, False)
    assert manager.check_health(timeout=10)
    enforce(live, True)
    assert manager.check_health(timeout=10)
    # The key is for a gate on this machine that asked for it.
    assert manager._key_after(200) is None
    assert VLLMServerManager("http://box.invalid:8000")._key_after(401) is None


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


def test_a_cached_token_ends_when_it_expires(live, monkeypatch):
    """The gate's minute never makes a token live longer than the token says itself."""
    token = {"Authorization": f"Bearer {sign_in(live)['access_token']}"}
    key = {"Authorization": f"Bearer {live['store'].mint_key('t-alice', 'work')}"}
    assert [call(live, each)[0] for each in (token, key, token)] == [200, 200, 200]
    clock = types.SimpleNamespace(monotonic=time.monotonic, time=lambda: time.time() + 30 * 86400)
    monkeypatch.setattr(model_gate_auth, "time", clock)
    assert [call(live, each)[0] for each in (token, key, token)] == [401, 200, 401]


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


def ask(live, method, path, bearer=None):
    """One request with its path sent as written; the status and what the engine saw of it."""
    Engine.seen = []
    Engine.release.set()
    connection = http.client.HTTPConnection("127.0.0.1", live["port"], timeout=10)
    try:
        headers = {"Authorization": f"Bearer {bearer}"} if bearer else {}
        connection.request(method, path, body=b"{}" if method == "POST" else None, headers=headers)
        response = connection.getresponse()
        response.read()
        return response.status, Engine.seen
    finally:
        connection.close()


def ask_raw(live, target, method="GET", bearer=None):
    """One request whose target no client library has tidied; the status and what the engine got."""
    Engine.seen, Engine.targets = [], []
    Engine.release.set()
    sign = f"Authorization: Bearer {bearer}\r\n" if bearer else ""
    with socket.create_connection(("127.0.0.1", live["port"]), timeout=10) as client:
        client.sendall(
            f"{method} {target} HTTP/1.1\r\nHost: h\r\n{sign}Connection: close\r\n\r\n".encode(
                "latin-1"
            )
        )
        with client.makefile("rb") as answer:
            status = int(answer.readline().split()[1])
            answer.read()
    return status, Engine.targets


ENGINE_ONLY = ("/generate", "/generate_from_file", "/health_generate", "/flush_cache")


@pytest.mark.parametrize("method", ["GET", "POST", "PUT", "DELETE"])
@pytest.mark.parametrize("path", [*ENGINE_ONLY, "/tokenize", "/no_such_path", "/"])
def test_an_engine_path_off_the_open_list_needs_a_sign_in(live, method, path):
    enforce(live, True)
    assert ask(live, method, path) == (401, [])


@pytest.mark.parametrize(
    "path",
    [
        "/generate/",
        "//generate",
        "/%67enerate",
        "/GENERATE",
        "/./generate",
        "/health/../generate",
        "/health/%2e%2e/generate",
        "/health/generate",
        "/v1/models/../../generate",
        "/v1/models/%2e%2e/%2E%2e/generate",
        "/v1/models/..%2f..%2fgenerate",
        "/v1/models/../files",
        "//v1/chat/completions",
        "/V1/chat/completions",
        "/%761/chat/completions",
        "/v1",
    ],
)
@pytest.mark.parametrize("method", ["GET", "POST"])
def test_another_spelling_of_a_closed_path_is_no_way_round(live, method, path):
    enforce(live, True)
    assert ask(live, method, path) == (401, [])


@pytest.mark.parametrize("method", ["POST", "PUT", "DELETE"])
def test_the_open_engine_paths_are_open_for_reading_only(live, method):
    enforce(live, True)
    for path in model_gate_auth.OPEN_ENGINE_PATHS:
        assert ask(live, method, path) == (401, []), path


# Bug #2613: what the engine serves outside `/v1/` besides the probes is not for the public port.
ENGINE_CONTROL = (
    *ENGINE_ONLY,
    "/generate/",
    "/GENERATE",
    "/health/generate",
    "/abort_request",
    "/pause_generation",
    "/update_weights_from_disk",
    "/start_profile",
    "/release_memory_occupation",
    "/encode",
    "/",
    "/no_such_path",
)


@pytest.mark.parametrize("path", ENGINE_CONTROL)
@pytest.mark.parametrize("method", ["GET", "POST", "PUT", "DELETE"])
def test_no_sign_in_opens_an_engine_control_route(live, method, path):
    token = sign_in(live)["access_token"]
    assert ask(live, method, path, token) == (404, [])
    enforce(live, True)
    assert ask(live, method, path, token) == (404, [])
    assert ask(live, method, path, "sk-ragon-wrong") == (401, [])


def test_a_sign_in_opens_tokenize_and_the_read_only_probes(live):
    token = sign_in(live)["access_token"]
    enforce(live, True)
    assert ask(live, "POST", "/tokenize", token) == (200, ["/tokenize"])
    assert ask(live, "POST", "/tokenize", "sk-ragon-wrong") == (401, [])
    for path in READ_ONLY_PATHS:
        if path not in ("/v1/models", PROBE_PATH):
            assert ask(live, "GET", path, token) == (200, [path])


@pytest.mark.parametrize("bearer", [None, "sk-ragon-wrong"])
def test_the_read_only_probes_stay_open_when_sign_in_is_required(live, bearer):
    enforce(live, True)
    probes = model_gate_auth.OPEN_ENGINE_PATHS
    for path in [
        *probes,
        "/health/",
        "/v1/models",
        "/v1/models/",
        "/v1/models/org/a-model",
        "/v1/models/a..b",
    ]:
        for method in ("GET", "HEAD"):
            status, _ = ask(live, method, path, bearer)
            assert status != 401, f"{method} {path}"
    assert ask(live, "GET", "/health", bearer) == (200, ["/health"])
    assert ask(live, "GET", "/health?x=1", bearer)[0] == 200
    assert set(probes) == {"/health", "/metrics", "/model_info", "/get_model_info"}
    assert set(probes) < set(READ_ONLY_PATHS)


@pytest.mark.parametrize("method", ["GET", "HEAD"])
@pytest.mark.parametrize("path", ["/server_info", "/get_server_info", "/version", "/ping"])
def test_what_the_engine_tells_about_itself_needs_a_sign_in(live, method, path):
    enforce(live, True)
    for spelling in (path, path + "/", path + "?x=1", path.replace("i", "%69")):
        assert ask(live, method, spelling) == (401, []), spelling
    assert ask(live, "GET", path, sign_in(live)["access_token"]) == (200, [path])


# Targets one parser reads as an open path and another as something else, or as nothing.
TWO_READINGS = (
    "http://host#/health",
    "http://host/generate#/health",
    "http:/flush_cache?u=http://x/health",
    "http:///health",
    "generate?u=http://x/health",
    "generate://x/health",
    "://x/health",
    "ftp://x/health",
    "http://user@host/health",
    "http://host\\@x/health",
    "/health#/../generate",
    "*",
    "health",
    "",
    "/health\t/generate",
    "/health\x7f",
    "/%%36%37enerate",
    "/health%",
    "/health%2",
    "/health%zz",
)


@pytest.mark.parametrize("required", [True, False])
@pytest.mark.parametrize("target", TWO_READINGS)
def test_a_target_that_can_be_read_two_ways_is_a_bad_request(live, target, required):
    enforce(live, required)
    assert ask_raw(live, target) == (400, [])


@pytest.mark.parametrize(
    "target",
    [
        "http://host?/health",
        "http://host?u=http://x/health",
        "http://host",
        "http://host//health",
        "HTTP://host/generate?/health",
        "//host/health",
        "/generate?u=http://x/health",
        "/generate%3F/../health",
        "/v1/models/%252e%252e/%252e%252e/generate",
        "/v1/models/%252e%252e%252fgenerate",
        "/v1/models/a%5c..%5c..%5cgenerate",
    ],
)
def test_a_target_that_only_looks_open_needs_a_sign_in(live, target):
    enforce(live, True)
    assert ask_raw(live, target) == (401, [])


@pytest.mark.parametrize(
    ("sent", "judged"),
    [
        ("http://host/health?x=1", "/health?x=1"),
        ("HTTPS://[::1]:8000/health", "/health"),
        ("/%68ealth", "/health"),
        ("/health?u=http://x/generate&y=%67", "/health?u=http://x/generate&y=%67"),
        ("/%76%31/models/org%2Fa%2dmodel", "/v1/models/org%2Fa-model"),
        ("/v1/models/a%20b", "/v1/models/a%20b"),
    ],
)
def test_the_engine_gets_the_path_that_was_judged(live, sent, judged):
    enforce(live, True)
    status, targets = ask_raw(live, sent)
    assert (status, targets) == (200, [judged])


def test_an_encoded_letter_does_not_hide_a_model_route(live):
    enforce(live, True)
    token = sign_in(live)["access_token"]
    for target in ("/%761/embeddings", "http://host/v%31/embeddings"):
        assert ask_raw(live, target, "POST") == (401, [])
        assert ask_raw(live, target, "POST", "sk-ragon-wrong") == (401, [])
        assert ask_raw(live, target, "POST", token) == (200, ["/v1/embeddings"])
    enforce(live, False)
    assert ask_raw(live, "/%6coad_lora_adapter", "POST") == (403, [])


@pytest.mark.parametrize("required", [True, False])
@pytest.mark.parametrize(
    "target",
    [
        "/v1%2Fchat%2Fcompletions",
        "/v1/chat%2fcompletions",
        "/v1/chat%5Ccompletions",
        "//load_lora_adapter",
        "/x/../load_lora_adapter",
        "/./generate",
        "/%256coad_lora_adapter",
        "/v1/models/..%2f..%2fgenerate",
        "/v1/models/%25252e%25252e/%25252e%25252e/generate",
    ],
)
def test_a_path_an_engine_could_read_as_another_route_is_never_forwarded(live, target, required):
    token = sign_in(live)["access_token"]
    enforce(live, required)
    assert ask_raw(live, target, "POST", token) == (400, [])


def test_what_the_gate_and_the_accounts_answer_stays_open_when_sign_in_is_required(live):
    routes = [
        ("GET", PROBE_PATH),
        *(("GET", path) for path in HEALTH_PATHS),
        ("GET", INFO_PATH),
        ("GET", VERSION_PATH),
        ("GET", CA_PATH),
        ("GET", "/.well-known/jwks.json"),
        ("GET", "/.well-known/openid-configuration"),
        ("GET", "/ragon/v1/setup"),
        ("GET", "/oauth/userinfo"),
        ("GET", "/ragon/v1/nodes"),
        ("GET", "/codex/device"),
        ("POST", "/api/accounts/deviceauth/token"),
        ("OPTIONS", "/generate"),
    ]
    before = {route: ask(live, *route) for route in routes}
    enforce(live, True)
    assert {route: ask(live, *route) for route in routes} == before
    assert all(seen == [] for _, seen in before.values()), before


@pytest.mark.parametrize("bearer", [None, "sk-ragon-wrong"])
def test_with_sign_in_off_the_engine_paths_are_not_served_and_not_counted(live, bearer):
    for path in (*ENGINE_ONLY, "/no_such_path", "/generate/", "/%67enerate"):
        assert ask(live, "POST", path, bearer) == (404, [])
    assert ask(live, "POST", "/%74okenize", bearer) == (200, ["/tokenize"])
    assert live["service"].auth.unauthenticated == {}
    assert not [line for line in live["lines"] if "auth refused" in line or "request user" in line]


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


ENFORCED = b"[node]\nauth_enforce = true\n"
UNREADABLE = {
    "a byte that is not UTF-8 in a comment": b"# caf\xe9\n" + ENFORCED,
    "a typo": b"[features\n" + ENFORCED,
    "a number of 5000 digits": ENFORCED + b"port = " + b"9" * 5000 + b"\n",
    "20000 brackets": ENFORCED + b"deep = " + b"[" * 20000 + b"\n",
}


@pytest.fixture
def node_config(tmp_path, monkeypatch):
    """The owner's `config.toml`, not written yet, and a gate folder an earlier start enforced in."""
    folder = tmp_path / "gate-folder"
    folder.mkdir()
    (folder / "auth.json").write_text('{"enforce": true}\n', encoding="utf-8")
    monkeypatch.setattr(model_gate, "GATE_DIR", folder)
    path = Path.home() / ".config" / "dreamference" / "config.toml"
    path.parent.mkdir(parents=True, exist_ok=True)
    return path


def staged_enforce():
    return ModelGateAuth(model_gate.GATE_DIR, None).enforce()


def assert_refused(start, path):
    with pytest.raises(SystemExit) as ended:
        start()
    said = str(ended.value)
    assert str(path) in said and "cannot be read" in said and "auth_enforce" in said
    assert staged_enforce(), "the gate's own copy no longer refuses"


@pytest.fixture
def no_collection():
    """No finalizer runs inside the case (tracker #3740).

    The deep config is parsed at the bottom of the stack. Garbage that earlier tests left would be
    finalized there if the collector ran, and fail the case with their own `RecursionError`.
    """
    gc.collect()
    gc.disable()
    yield
    gc.enable()


@pytest.fixture
def garbage_that_needs_room():
    """What another test can leave behind: garbage whose finalizer needs some stack, again and again."""
    planting = [True]

    def deeper(left):
        if left:
            deeper(left - 1)

    class Garbage:
        def __init__(self):
            self.cycle = self

        def __del__(self):
            if planting[0]:
                Garbage()
                deeper(100)

    before = gc.get_threshold()
    Garbage()
    gc.set_threshold(10)
    yield
    planting[0] = False
    gc.set_threshold(*before)
    gc.collect()


def test_garbage_of_an_earlier_test_is_not_finalized_inside_a_deep_parse(
    garbage_that_needs_room, no_collection, node_config, monkeypatch
):
    test_a_config_that_cannot_be_read_never_turns_enforcement_off(
        node_config, monkeypatch, UNREADABLE["20000 brackets"]
    )


@pytest.mark.usefixtures("no_collection")
@pytest.mark.parametrize("text", UNREADABLE.values(), ids=UNREADABLE.keys())
def test_a_config_that_cannot_be_read_never_turns_enforcement_off(node_config, monkeypatch, text):
    """ragon-tracker#2215: it read as an empty file, so the gate served without a credential."""
    node_config.write_bytes(text)
    commands = []
    monkeypatch.setattr(model_gate.subprocess, "run", lambda command, **_: commands.append(command))
    assert_refused(ModelGate.write_auth_settings, node_config)
    assert_refused(lambda: ModelGate.start(8000, "image"), node_config)
    assert commands == [], "the gate that runs was touched"


@pytest.mark.usefixtures("no_collection")
@pytest.mark.parametrize("text", UNREADABLE.values(), ids=UNREADABLE.keys())
def test_server_start_ends_before_docker_on_a_config_that_cannot_be_read(
    node_config, monkeypatch, text
):
    """Not only the gate: without one the engine would serve the public port itself."""
    node_config.write_bytes(text)
    looked = []
    monkeypatch.setattr(
        VLLMServerManager, "is_docker_available", lambda self: looked.append(1) or False
    )
    assert_refused(lambda: DreamferenceCLIController.run_cli(["server", "start"]), node_config)
    assert_refused(lambda: VLLMServerManager().start_server(), node_config)
    assert looked == []


def test_a_config_that_is_a_folder_or_a_dead_link_cannot_be_read_either(node_config):
    node_config.mkdir()
    assert_refused(ModelGate.write_auth_settings, node_config)
    node_config.rmdir()
    if sys.platform != "win32":  # a link there needs a right a test may lack
        node_config.symlink_to(node_config.with_name("not-mounted.toml"))
        assert_refused(ModelGate.write_auth_settings, node_config)


@pytest.mark.skipif(
    sys.platform == "win32" or os.geteuid() == 0, reason="needs file modes that hold for the user"
)
@pytest.mark.parametrize("closed", ["the file", "its folder"])
def test_a_config_closed_to_the_user_is_not_an_absent_one(node_config, closed):
    node_config.write_bytes(ENFORCED)
    path = node_config if closed == "the file" else node_config.parent
    mode = path.stat().st_mode
    path.chmod(0)
    try:
        assert_refused(ModelGate.write_auth_settings, node_config)
    finally:
        path.chmod(mode)


@pytest.mark.parametrize(
    ("text", "enforced"),
    [
        (ENFORCED, True),
        (b"[node]\nauth_enforce = false\n", False),
        (b"[features]\npublic_web = true\n", False),
        (None, False),
    ],
)
def test_a_config_that_can_be_read_or_is_absent_decides_as_before(
    node_config, monkeypatch, text, enforced
):
    if text is not None:
        node_config.write_bytes(text)
    ModelGate.write_auth_settings()
    assert staged_enforce() is enforced
    assert NodeSettings.auth_enforce() is enforced
    (model_gate.GATE_DIR / "auth.json").write_text(json.dumps({"enforce": not enforced}))
    with monkeypatch.context() as patched:
        patched.setattr(ModelGate, "stage_tls", classmethod(lambda cls: None))
        patched.setattr(ModelGate, "app_server_launcher", classmethod(lambda cls: None))
        patched.setattr(model_gate.subprocess, "run", lambda *_, **__: None)
        assert ModelGate.start(8000, "image") is False  # no container here: files only
    assert staged_enforce() is enforced
    # The start goes on to its next step, which looks for Docker.
    monkeypatch.setattr(VLLMServerManager, "is_docker_available", lambda self: False)
    with pytest.raises(RuntimeError, match="Docker"):
        VLLMServerManager().start_server()


DAMAGED = {
    "empty": b"",
    "half written": b'{"enfo',
    "not UTF-8": b'{"enforce": false, "x": "\xe9"}',
    "a number of 5000 digits": b'{"enforce": false, "x": ' + b"9" * 5000 + b"}",
    "100000 brackets": b"[" * 100000,
    "a list": b"[]",
    "no setting": b"{}",
    "a setting that is no boolean": b'{"enforce": "false"}',
}


@pytest.mark.parametrize("text", DAMAGED.values(), ids=DAMAGED.keys())
def test_a_damaged_gate_setting_keeps_the_last_value_or_enforces(live, text):
    """ragon-tracker#2307: it read as "off", so a request without a credential was served."""
    path = live["state"] / "auth.json"
    path.write_bytes(text)
    assert call(live)[:2] == (401, SIGN_IN_BYTES), "no value is known: refused"
    for value, status in ((False, 200), (True, 401), (False, 200)):
        enforce(live, value)
        assert call(live)[0] == status
        path.write_bytes(text)
        assert call(live)[0] == status, "the last value read holds"


def test_only_a_gate_setting_that_never_was_there_is_off(tmp_path):
    path = tmp_path / "auth.json"
    auth = ModelGateAuth(str(tmp_path), None)
    assert auth.enforce() is False
    path.mkdir()
    assert auth.enforce() is True, "there, and not readable"
    path.rmdir()
    path.write_text('{"enforce": true}', encoding="utf-8")
    assert auth.enforce() is True
    path.unlink()
    assert auth.enforce() is True, "it was there"
    if sys.platform != "win32":  # a link there needs a right a test may lack
        path.symlink_to(tmp_path / "not-mounted.json")
        assert ModelGateAuth(str(tmp_path), None).enforce() is True


def test_a_running_gate_never_meets_a_half_written_setting(node_config, monkeypatch):
    """The write cut off at its worst moment: the file is open and empty, then the disk is full."""
    node_config.write_bytes(ENFORCED)
    seen = []

    def cut_off(self, *_, **__):
        with self.open("w"):
            seen.append((model_gate.GATE_DIR / "auth.json").read_bytes())
        raise OSError(28, "No space left on device")

    before = (model_gate.GATE_DIR / "auth.json").read_bytes()
    with monkeypatch.context() as patched:
        patched.setattr(Path, "write_text", cut_off)
        with pytest.raises(OSError, match="No space"):
            ModelGate.write_auth_settings()
    assert seen == [before]
    assert (model_gate.GATE_DIR / "auth.json").read_bytes() == before
    ModelGate.write_auth_settings()
    assert staged_enforce() is True


def test_oversized_accounts_reply_cannot_admit_or_cache_a_bearer(tmp_path, monkeypatch):
    writer = Mock()
    writer.drain = AsyncMock()

    async def connect(*args):
        reader = asyncio.StreamReader()
        reader.feed_data(b'HTTP/1.1 200 OK\r\n\r\n{"name":"u","model":"m"}')
        reader.feed_data(b" " * (1 << 20))
        reader.feed_eof()
        return reader, writer

    monkeypatch.setattr(asyncio, "open_connection", connect)
    gate = ModelGateAuth(str(tmp_path), ("127.0.0.1", 9))
    outcome = asyncio.run(gate.check_credential("sk-ragon-test", []))
    assert outcome["status"] == 401 and outcome["user"] is None
    assert not gate.cache
    writer.close.assert_called_once()


def test_a_primary_without_nodes_counts_each_accounts_tokens(live):
    """#2247: with no FrontDoor nothing wrote the counts Admin's usage adds up."""
    from dreamference.node.group_endpoint.routing_log import RoutingLog

    Engine.tail = b'data: {"usage":{"prompt_tokens":11,"completion_tokens":4}}\n\n'
    (live["state"] / "runtime").mkdir()  # as the gate's start makes it
    tokens = sign_in(live)
    bearer = {"Authorization": f"Bearer {tokens['access_token']}"}
    assert call(live, bearer)[0] == 200
    assert call(live, bearer)[0] == 200
    assert call(live)[0] == 200  # no account: counted for nobody
    user_id = live["store"].user_by_name("t-alice")["user_id"]
    day = time.strftime("%Y-%m-%d", time.gmtime())
    deadline = time.monotonic() + 10
    while time.monotonic() < deadline:  # a thread of its own writes the lines
        if RoutingLog.tokens(live["state"], day, day)[(day, user_id)] == 30:
            break
        time.sleep(0.05)
    assert dict(RoutingLog.tokens(live["state"], day, day)) == {(day, user_id): 30}
