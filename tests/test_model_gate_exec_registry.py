"""The primary's authenticated exec-server registry and its independent rendezvous."""

import asyncio
import base64
import contextlib
import json
import os
import secrets
import socket
from contextlib import asynccontextmanager
from pathlib import Path
from typing import NamedTuple
from urllib.parse import urlsplit

import pytest

from dreamference.vllm_server import model_gate
from dreamference.vllm_server.model_gate_exec_registry import FEATURE_FILE, PROFILE
from dreamference.vllm_server.model_gate_relay import RelayAccount, RelayError
from dreamference.vllm_server.model_gate_router import WsLink
from dreamference.vllm_server.model_gate_service import ModelGateService
from dreamference.vllm_server.model_gate_tls import CA_CERT, ModelGateTls

ENVIRONMENT = "fixture-executor"
REGISTER = f"/cloud/environment/{ENVIRONMENT}/register"
CONNECT = f"/cloud/environment/{ENVIRONMENT}/connect"
VALIDATE = f"/cloud/environment/{ENVIRONMENT}/validate"
EXECUTOR = "executor-fixture"
HARNESS = "harness-fixture"
FOREIGN = "foreign-fixture"


def public_key(name):
    return {"suite": "fixture-suite", "x25519_public_key": name, "mlkem768_public_key": name}


@asynccontextmanager
async def primary(state, monkeypatch, enabled, tls_dir=None):
    (state / "placement.json").write_text(json.dumps({"node_id": "primary", "role": "primary"}))
    if enabled is not None:
        (state / FEATURE_FILE).write_text(json.dumps({"remote_sessions": enabled}))
    gate = ModelGateService(
        ("localhost", 0), ("localhost", 1), str(state), tls_dir=str(tls_dir) if tls_dir else None
    )

    async def identify(bearer):
        if bearer in (EXECUTOR, HARNESS):
            return RelayAccount("same-account", "fixture")
        if bearer == FOREIGN:
            return RelayAccount("other-account", "fixture")
        return None

    monkeypatch.setattr(gate.control.hosts, "identify", identify)
    listener = await asyncio.start_server(
        gate.handle, "localhost", 0, family=socket.AF_INET, ssl=gate.tls_context
    )
    async with listener:
        yield listener.sockets[0].getsockname()[1], gate


async def post(port, path, bearer, body):
    reader, writer = await asyncio.open_connection("localhost", port)
    data = json.dumps(body).encode()
    writer.write(
        (
            f"POST {path} HTTP/1.1\r\nHost: localhost:{port}\r\n"
            f"Authorization: Bearer {bearer}\r\nContent-Length: {len(data)}\r\n\r\n"
        ).encode()
        + data
    )
    await writer.drain()
    try:
        headers = await reader.readuntil(b"\r\n\r\n")
        return int(headers.split()[1]), json.loads(await reader.read())
    finally:
        writer.close()
        await writer.wait_closed()


@asynccontextmanager
async def socket_at(url):
    address = urlsplit(url)
    reader, writer = await asyncio.open_connection(address.hostname, address.port)
    key = base64.b64encode(secrets.token_bytes(16)).decode()
    writer.write(
        (
            f"GET {address.path}?{address.query} HTTP/1.1\r\nHost: {address.netloc}\r\n"
            f"Upgrade: websocket\r\nConnection: Upgrade\r\nSec-WebSocket-Key: {key}\r\n"
            "Sec-WebSocket-Version: 13\r\n\r\n"
        ).encode()
    )
    await writer.drain()
    link = WsLink(reader, writer, server_side=False)
    try:
        response = await reader.readuntil(b"\r\n\r\n")
        assert response.startswith(b"HTTP/1.1 101 ")
        yield link
    finally:
        await link.close()
        with contextlib.suppress(ConnectionError):
            await writer.wait_closed()


@pytest.mark.parametrize("enabled", [None, False], ids=["default", "explicit"])
def test_exec_registry_is_off_by_default(tmp_path, monkeypatch, enabled):
    async def scenario():
        async with primary(tmp_path, monkeypatch, enabled) as (port, _gate):
            for path in (REGISTER, CONNECT, VALIDATE):
                status, result = await post(port, path, EXECUTOR, {})
                assert status == 404
                assert result["error"]["code"] == "not_found"

    asyncio.run(asyncio.wait_for(scenario(), 10))


def test_opted_in_primary_keeps_env_identity_and_relays_only_to_its_account(tmp_path, monkeypatch):
    async def scenario():
        registration_key = public_key("executor")
        harness_key = public_key("client")
        async with primary(tmp_path, monkeypatch, True) as (port, _gate):
            registration = {"security_profile": PROFILE, "executor_public_key": registration_key}
            status, executor = await post(port, REGISTER, EXECUTOR, registration)
            assert status == 200
            assert executor["environment_id"] == ENVIRONMENT
            async with socket_at(executor["url"]) as server:
                for bearer, expected in ((FOREIGN, 404), ("invalid", 401)):
                    status, _ = await post(
                        port, CONNECT, bearer, {"harness_public_key": harness_key}
                    )
                    assert status == expected
                status, harness = await post(
                    port, CONNECT, HARNESS, {"harness_public_key": harness_key}
                )
                assert status == 200
                assert harness["environment_id"] == ENVIRONMENT
                assert harness["executor_registration_id"] == executor["executor_registration_id"]
                assert harness["executor_public_key"] == registration_key
                async with socket_at(harness["url"]) as client:
                    grant = {
                        "executor_registration_id": executor["executor_registration_id"],
                        "harness_public_key": harness_key,
                        "harness_key_authorization": harness["harness_key_authorization"],
                    }
                    assert await post(port, VALIDATE, EXECUTOR, grant) == (200, {"valid": True})
                    wrong_key = {**grant, "harness_public_key": public_key("different")}
                    assert await post(port, VALIDATE, EXECUTOR, wrong_key) == (
                        200,
                        {"valid": False},
                    )
                    await client.send_binary(b"opaque request")
                    assert await server.recv_binary() == b"opaque request"
                    await server.send_binary(b"opaque response")
                    assert await client.recv_binary() == b"opaque response"
                assert await server.recv_binary() is None
            async with socket_at(executor["url"]):
                status, reconnected = await post(
                    port, CONNECT, HARNESS, {"harness_public_key": harness_key}
                )
                assert status == 200
                assert reconnected["environment_id"] == ENVIRONMENT
                assert (
                    reconnected["executor_registration_id"] == executor["executor_registration_id"]
                )
                assert (
                    reconnected["harness_key_authorization"] != harness["harness_key_authorization"]
                )

    asyncio.run(asyncio.wait_for(scenario(), 10))


@pytest.mark.parametrize(
    ("text", "expected"),
    [
        ("", False),
        ("[features]\nremote_sessions = false\n", False),
        ("[features]\nremote_sessions = true\n", True),
    ],
)
def test_gate_stages_only_the_explicit_switch(tmp_path, monkeypatch, text, expected):
    monkeypatch.setenv("CODEX_HOME", str(tmp_path))
    monkeypatch.setattr(model_gate, "GATE_DIR", tmp_path)
    (tmp_path / "config.toml").write_text('model = "fixture"\n' + text)
    model_gate.ModelGate.write_remote_session_features()
    assert json.loads((tmp_path / FEATURE_FILE).read_text()) == {"remote_sessions": expected}


def stub_responses():
    """A fixed Responses wire fixture that records the caller's workspace context."""
    requests = []

    async def serve(reader, writer):
        try:
            head = (await reader.readuntil(b"\r\n\r\n")).decode()
            headers = dict(line.split(":", 1) for line in head.splitlines()[1:] if ":" in line)
            size = int(
                {key.lower(): value for key, value in headers.items()}.get("content-length", 0)
            )
            request = json.loads(await reader.readexactly(size)) if size else None
            if head.startswith("POST /v1/responses "):
                requests.append(request)
                events = [
                    {"type": "response.created", "response": {"id": "fixture-response"}},
                    {
                        "type": "response.output_item.done",
                        "item": {
                            "type": "message",
                            "role": "assistant",
                            "id": "fixture-message",
                            "content": [{"type": "output_text", "text": "fixture reply"}],
                        },
                    },
                    {"type": "response.completed", "response": {"id": "fixture-response"}},
                ]
                body = "".join(f"data: {json.dumps(item)}\n\n" for item in events).encode()
                status = b"200 OK\r\nContent-Type: text/event-stream"
            else:
                body = b'{"object":"list","data":[]}'
                status = b"200 OK\r\nContent-Type: application/json"
            writer.write(
                b"HTTP/1.1 "
                + status
                + f"\r\nContent-Length: {len(body)}\r\nConnection: close\r\n\r\n".encode()
                + body
            )
            await writer.drain()
        finally:
            writer.close()
            await writer.wait_closed()

    return serve, requests


async def wait_for_executor(gate, previous=None):
    """Wait for the real executor to open its rendezvous WebSocket."""
    async with asyncio.timeout(12):
        while True:
            entry = gate.exec_registry.entries.get(("same-account", ENVIRONMENT))
            if entry is not None and entry.link is not None and entry.link is not previous:
                return entry.registration_id, entry.link
            await asyncio.sleep(0.05)


async def run_harness(binary, workspace, decoy, harness_home, common, base):
    # The harness sees the same absolute workspace path with a different AGENTS.md.
    # Only the executor can read the marker that must reach the Responses fixture.
    client = await asyncio.create_subprocess_exec(
        "bwrap",
        "--bind",
        "/",
        "/",
        "--ro-bind",
        str(decoy),
        str(workspace),
        binary,
        "exec",
        "--ephemeral",
        "--skip-git-repo-check",
        "-C",
        str(workspace),
        "Read the workspace instructions.",
        cwd=harness_home,
        env={
            **common,
            "HOME": str(harness_home),
            "CODEX_HOME": str(harness_home),
            "CODEX_EXEC_SERVER_NOISE_REGISTRY_URL": base,
            "CODEX_EXEC_SERVER_NOISE_ENVIRONMENT_ID": ENVIRONMENT,
            "CODEX_EXEC_SERVER_NOISE_AUTH_TOKEN": HARNESS,
        },
        stdout=asyncio.subprocess.PIPE,
        stderr=asyncio.subprocess.DEVNULL,
    )
    try:
        stdout, _ = await asyncio.wait_for(client.communicate(), 18)
    finally:
        if client.returncode is None:
            client.kill()
            await client.wait()
    assert client.returncode == 0
    return stdout


class Installed(NamedTuple):
    """The candidate executable, a primary behind a private CA and a separate client's files."""

    binary: str
    workspace: Path
    decoy: Path
    executor_home: Path
    harness_home: Path
    common: dict
    base: str
    gate: ModelGateService
    requests: list
    marker: str

    def serving(self, *arguments, stdout=asyncio.subprocess.DEVNULL, **credentials):
        """An `exec-server` command as installed: no model server, no launcher bypass."""
        env = {
            **self.common,
            "HOME": str(self.executor_home),
            "CODEX_HOME": str(self.executor_home),
            **credentials,
        }
        return running(
            self.binary, "exec-server", *arguments, cwd=self.workspace, env=env, stdout=stdout
        )

    async def read_as_client(self):
        """One turn of the second client, and what its model was sent."""
        # Only the harness, a model command with its own provider here, skips the launcher's model
        # preflight.
        seen = len(self.requests)
        stdout = await run_harness(
            self.binary,
            self.workspace,
            self.decoy,
            self.harness_home,
            {**self.common, "RAGON_UPSTREAM_TESTS": "1"},
            self.base,
        )
        assert b"fixture reply" in stdout
        assert len(self.requests) == seen + 1
        return json.dumps(self.requests[-1])


@asynccontextmanager
async def running(*command, **options):
    process = await asyncio.create_subprocess_exec(
        *command, stderr=asyncio.subprocess.DEVNULL, **options
    )
    try:
        yield process
    finally:
        if process.returncode is None:
            process.terminate()
            await process.wait()


@asynccontextmanager
async def installed(tmp_path, monkeypatch, enabled):
    binary = os.environ.get("RAGON_TEST_EXEC_REGISTRY_BINARY")
    if not binary:
        pytest.skip(
            "set RAGON_TEST_EXEC_REGISTRY_BINARY to the candidate executable in the isolated build checkout"
        )
    marker = f"remote instructions {secrets.token_urlsafe(16)}"
    workspace, decoy, executor_home, harness_home = [
        tmp_path / name for name in ("workspace", "decoy", "executor-home", "harness-home")
    ]
    for directory in (workspace, decoy, executor_home, harness_home):
        directory.mkdir()
    (workspace / "AGENTS.md").write_text(marker)
    (decoy / "AGENTS.md").write_text("client-only instructions")
    # The primary as another machine sees it: TLS under a private CA the client pins.
    tls_dir = ModelGateTls.ensure(tmp_path / "tls", ["localhost"])
    serve, requests = stub_responses()
    provider = await asyncio.start_server(serve, "localhost", 0, family=socket.AF_INET)
    provider_port = provider.sockets[0].getsockname()[1]
    (harness_home / "config.toml").write_text(
        'model = "gpt-5.2"\nmodel_provider = "fixture"\n'
        '[model_providers.fixture]\nname = "fixture"\nwire_api = "responses"\n'
        f'base_url = "http://localhost:{provider_port}/v1"\n'
    )
    common = {
        "PATH": os.environ["PATH"],
        "CODEX_CA_CERTIFICATE": str(tls_dir / CA_CERT),
        "XDG_CACHE_HOME": str(tmp_path / "cache"),
    }
    async with provider, primary(tmp_path, monkeypatch, enabled, tls_dir) as (port, gate):
        yield Installed(
            str(Path(binary).resolve(strict=True)),
            workspace,
            decoy,
            executor_home,
            harness_home,
            common,
            f"https://localhost:{port}",
            gate,
            requests,
            marker,
        )


def registration(base):
    return ("--remote", base, "--environment-id", ENVIRONMENT, "--remote-transport", "noise")


@pytest.mark.installed_binary
def test_pinned_executor_reads_remote_fixture_and_reconnects(tmp_path, monkeypatch):
    async def scenario():
        async with (
            installed(tmp_path, monkeypatch, True) as case,
            case.serving(*registration(case.base), CODEX_API_KEY=EXECUTOR),
        ):
            first_registration, link = await wait_for_executor(case.gate)
            for _attempt in range(2):
                request = await case.read_as_client()
                assert case.marker in request
                assert "client-only instructions" not in request
                registered, link = await wait_for_executor(case.gate, previous=link)
                assert registered == first_registration

    asyncio.run(asyncio.wait_for(scenario(), 55))


@asynccontextmanager
async def separate_executor(case):
    """An executor somebody else started: its own listener, no registration, no credential."""
    async with case.serving(
        "--listen", "ws://127.0.0.1:0", stdout=asyncio.subprocess.PIPE
    ) as executor:
        url = (await asyncio.wait_for(executor.stdout.readline(), 12)).decode().strip()
        assert url.startswith("ws://127.0.0.1:")
        yield executor, url


@pytest.mark.installed_binary
def test_forward_registers_a_running_executor_until_the_forwarder_exits(tmp_path, monkeypatch):
    async def scenario():
        async with (
            installed(tmp_path, monkeypatch, True) as case,
            separate_executor(case) as (executor, url),
        ):
            assert not case.gate.exec_registry.entries
            forward = ("forward", "--connect", url, *registration(case.base))
            async with case.serving(*forward, CODEX_API_KEY=EXECUTOR) as forwarder:
                await wait_for_executor(case.gate)
                request = await case.read_as_client()
                assert case.marker in request
                assert "client-only instructions" not in request
                forwarder.terminate()
                await asyncio.wait_for(forwarder.wait(), 12)
            # The forwarder owned the registration; the executor behind it runs on, unreachable.
            async with asyncio.timeout(5):
                while any(entry.link for entry in case.gate.exec_registry.entries.values()):
                    await asyncio.sleep(0.05)
            assert executor.returncode is None
            _reader, writer = await asyncio.open_connection("127.0.0.1", urlsplit(url).port)
            writer.close()
            await writer.wait_closed()
            identity = ("same-account", ENVIRONMENT)
            request = {"harness_public_key": public_key("client")}
            registry = case.gate.exec_registry
            # Inside the reconnect window a client is told to retry (#2420), after it: not found.
            with pytest.raises(RelayError) as refused:
                registry.operation(identity, "connect", request, "wss://localhost")
            assert (refused.value.status, refused.value.code) == (409, "environment_offline")
            registry.entries[identity].deadline = 0.0
            with pytest.raises(RelayError) as refused:
                registry.operation(identity, "connect", request, "wss://localhost")
            assert refused.value.status == 404

    asyncio.run(asyncio.wait_for(scenario(), 55))


@pytest.mark.installed_binary
@pytest.mark.parametrize("enabled", [None, False], ids=["default", "explicit"])
def test_forward_registers_nothing_with_the_switch_off(tmp_path, monkeypatch, enabled):
    async def scenario():
        async with (
            installed(tmp_path, monkeypatch, enabled) as case,
            separate_executor(case) as (executor, url),
        ):
            forward = ("forward", "--connect", url, *registration(case.base))
            async with case.serving(*forward, CODEX_API_KEY=EXECUTOR) as forwarder:
                assert await asyncio.wait_for(forwarder.wait(), 30) != 0
            assert not case.gate.exec_registry.entries
            assert executor.returncode is None

    asyncio.run(asyncio.wait_for(scenario(), 55))


async def attached(port):
    """Register the executor and attach one client; returns (registration, executor leg, grant)."""
    registration = {"security_profile": PROFILE, "executor_public_key": public_key("executor")}
    status, executor = await post(port, REGISTER, EXECUTOR, registration)
    assert status == 200
    return registration, executor


def test_a_cut_client_link_is_retryable_until_the_executor_is_back(tmp_path, monkeypatch):
    """Bug #2420: a cut client link answers 409 environment_offline, then 200, never a final 404."""

    async def scenario():
        harness_key = public_key("client")
        async with primary(tmp_path, monkeypatch, True) as (port, _gate):
            registration, executor = await attached(port)
            async with socket_at(executor["url"]) as server:
                status, grant = await post(
                    port, CONNECT, HARNESS, {"harness_public_key": harness_key}
                )
                assert status == 200
                async with socket_at(grant["url"]) as client:
                    client.writer.transport.abort()
                    assert await server.recv_binary() is None
                status, answer = await post(
                    port, CONNECT, HARNESS, {"harness_public_key": harness_key}
                )
                assert (status, answer["error"]["code"]) == (409, "environment_offline")
                status, _ = await post(port, CONNECT, FOREIGN, {"harness_public_key": harness_key})
                assert status == 404
            status, again = await post(port, REGISTER, EXECUTOR, registration)
            assert status == 200
            async with socket_at(again["url"]):
                status, _ = await post(port, CONNECT, FOREIGN, {"harness_public_key": harness_key})
                assert status == 404
                status, back = await post(
                    port, CONNECT, HARNESS, {"harness_public_key": harness_key}
                )
                assert status == 200
                assert back["executor_registration_id"] == executor["executor_registration_id"]

    asyncio.run(asyncio.wait_for(scenario(), 10))


def test_a_client_that_vanished_without_closing_frees_its_slot(tmp_path, monkeypatch):
    """Bug #2420: a vanished client (no close frame) gives its slot free after the idle limit."""
    from dreamference.vllm_server import model_gate_exec_registry as registry

    monkeypatch.setattr(registry, "PING_INTERVAL", 0.05, raising=False)
    monkeypatch.setattr(registry, "IDLE_LIMIT", 0.4, raising=False)

    async def scenario():
        harness_key = public_key("client")
        async with primary(tmp_path, monkeypatch, True) as (port, _gate):
            registration, executor = await attached(port)
            async with socket_at(executor["url"]) as server:
                # The executor reads, so it answers pings; the client below never reads.
                waiting = asyncio.create_task(server.recv_binary())
                status, grant = await post(
                    port, CONNECT, HARNESS, {"harness_public_key": harness_key}
                )
                assert status == 200
                async with socket_at(grant["url"]):
                    status, answer = await post(
                        port, CONNECT, HARNESS, {"harness_public_key": harness_key}
                    )
                    assert (status, answer["detail"]) == (409, "Environment already has a client")
                    assert await asyncio.wait_for(waiting, 5) is None
            status, again = await post(port, REGISTER, EXECUTOR, registration)
            assert status == 200
            async with socket_at(again["url"]):
                status, _ = await post(port, CONNECT, HARNESS, {"harness_public_key": harness_key})
                assert status == 200

    asyncio.run(asyncio.wait_for(scenario(), 15))
