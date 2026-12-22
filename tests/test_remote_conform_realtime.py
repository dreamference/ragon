"""Loopback conformance proof for the shared realtime RPC lifecycle."""

import asyncio
import contextlib
import json
import socket

import pytest
from remote_conform import MockModel, Rpc, app_server, binary, normalize
from remote_conform_runs import prepare
from test_model_gate_session_ws import (
    CLOSE,
    GOOD,
    PING,
    PONG,
    TEXT,
    accept_key,
    frame,
    quiet,  # noqa: F401 - used by fixtures
    read_frame,
    signed_in,  # noqa: F401 - used by fixtures
    with_gate,
)

pytestmark = pytest.mark.installed_binary
METHOD = "thread/realtime/"
TRANSCRIPT = "realtime fixture transcript"
AUDIO = {"data": "BQYH", "sampleRate": 24000, "numChannels": 1, "samplesPerChannel": 480}
TEXT_INPUT = "realtime fixture text"
SPEECH_INPUT = "realtime fixture speech"
EXPERIMENTAL = {"experimentalApi": True}
LOOPBACK = "localhost"
PROVIDER_REPLIES = {
    "session.update": {"type": "session.updated", "session": {"id": "test-session"}},
    "input_audio_buffer.append": {
        "type": "conversation.item.input_audio_transcription.delta",
        "delta": TRANSCRIPT,
    },
    "response.create": {
        "type": "response.output_audio.delta",
        "delta": "AQID",
        "sample_rate": 24000,
        "channels": 1,
        "samples_per_channel": 512,
    },
}


class RealtimeProvider:
    def __init__(self):
        self.events = []
        self.requests = []
        self.closed = asyncio.Event()
        self.error = None

    async def upgrade(self, reader, writer):
        head = (await reader.readuntil(b"\r\n\r\n")).split(b"\r\n")
        self.requests.append(head[0])
        assert head[0].split()[1].split(b"?", 1)[0] == b"/v1/realtime"
        headers = dict(line.lower().split(b":", 1) for line in head[1:] if line)
        key = next(
            line.partition(b":")[2].strip()
            for line in head
            if line.lower().startswith(b"sec-websocket-key:")
        )
        assert headers[b"upgrade"].strip() == b"websocket"
        writer.write(
            b"HTTP/1.1 101 Switching Protocols\r\nUpgrade: websocket\r\n"
            b"Connection: Upgrade\r\nSec-WebSocket-Accept: " + accept_key(key) + b"\r\n\r\n"
        )
        await writer.drain()

    async def serve(self, reader, writer):
        try:
            await self.upgrade(reader, writer)

            while True:
                opcode, payload = await read_frame(reader)
                if opcode == CLOSE:
                    writer.write(frame(CLOSE, payload, masked=False))
                    await writer.drain()
                    return
                if opcode == PING:
                    writer.write(frame(PONG, payload, masked=False))
                    await writer.drain()
                if opcode != TEXT:
                    continue
                event = json.loads(payload)
                self.events.append(event)
                response = PROVIDER_REPLIES.get(event["type"])
                if response:
                    writer.write(frame(TEXT, json.dumps(response).encode(), masked=False))
                    await writer.drain()
        except (asyncio.IncompleteReadError, ConnectionError):
            pass
        except (AssertionError, KeyError, ValueError) as exc:
            self.error = exc
        finally:
            writer.close()
            with contextlib.suppress(ConnectionError):
                await writer.wait_closed()
            self.closed.set()


async def setup_rpc(port, experimental):
    rpc = await Rpc.attach(port, GOOD)
    initialized = await rpc.call(
        "initialize",
        {
            "clientInfo": {"name": "realtime-proof", "version": "0"},
            "capabilities": EXPERIMENTAL if experimental else None,
        },
    )
    assert "result" in initialized, initialized
    await rpc.send({"method": "initialized"})
    return rpc


async def result(rpc, method, params):
    reply = await rpc.call(METHOD + method, params)
    assert "result" in reply, reply
    return reply["result"]


async def notification(rpc, suffix, thread_id):
    method = METHOD + suffix
    if not any(direction == "in" and entry.get("method") == method for direction, entry in rpc.log):
        await rpc.until(method)
    row = next(
        entry["params"]
        for direction, entry in rpc.log
        if direction == "in" and entry.get("method") == method
    )
    assert row["threadId"] == thread_id, row
    return row


async def exchange(port):
    rpc = await setup_rpc(port, experimental=True)
    try:
        voices = await result(rpc, "listVoices", {})
        assert "alloy" in voices["voices"]["v2"]
        thread = (await rpc.call("thread/start", {}))["result"]["thread"]["id"]
        params = {"threadId": thread}
        started_reply = await result(
            rpc,
            "start",
            {**params, "version": "v2", "outputModality": "audio", "includeStartupContext": False},
        )
        started = await notification(rpc, "started", thread)
        assert started["version"] == "v2"
        await result(rpc, "appendAudio", {**params, "audio": AUDIO})
        transcript = await notification(rpc, "transcript/delta", thread)
        assert transcript["delta"] == TRANSCRIPT
        await result(rpc, "appendText", {**params, "text": TEXT_INPUT, "role": "user"})
        await result(rpc, "appendSpeech", {**params, "text": SPEECH_INPUT})
        output = await notification(rpc, "outputAudio/delta", thread)
        assert output["audio"]["data"] == "AQID"
        await result(rpc, "stop", params)
        closed = await notification(rpc, "closed", thread)
        assert closed["reason"] == "requested"
        return normalize([voices, started_reply, started, transcript, output, closed])
    finally:
        await rpc.close()


async def run_server(tmp_path, executable, mode, scenario):
    home = tmp_path / "home"
    home.mkdir(parents=True)
    sock_dir = tmp_path / "s"
    sock_dir.mkdir(mode=0o700)
    sock = sock_dir / "g.sock"
    provider = RealtimeProvider()
    server = await asyncio.start_server(provider.serve, LOOPBACK, 0, family=socket.AF_INET)
    model = await MockModel().start()
    provider_port = server.sockets[0].getsockname()[1]
    prepare(home, model.port, "never")
    config = home / "codex" / "config.toml"
    config.write_text(
        f'experimental_realtime_ws_base_url = "http://{LOOPBACK}:{provider_port}/v1"\n'
        + config.read_text(),
        encoding="utf-8",
    )
    prefix = ()
    if mode == "reference":
        # The pinned stock provider needs synthetic API authentication for its WebSocket.
        (home / "codex" / "auth.json").write_text(
            json.dumps({"auth_mode": "apikey", "OPENAI_API_KEY": "fixture"}), encoding="utf-8"
        )
    else:
        prefix = ("env", f"RAGON_SHARED_REALTIME_PORT={provider_port if mode == 'on' else 0}")

    async def against_gate(gate_port, _app):
        receipt = await scenario(gate_port)
        if mode in {"reference", "on"}:
            await asyncio.wait_for(provider.closed.wait(), timeout=5)
        return receipt

    try:
        with app_server(
            executable,
            home,
            "--listen",
            f"unix://{sock}",
            wait_for=sock.exists,
            prefix=prefix,
            model_port=None if mode == "reference" else model.port,
        ):
            receipt = await with_gate(tmp_path, against_gate, app_socket=str(sock))
        assert provider.error is None, provider.error
        return receipt, provider.requests, provider.events
    finally:
        server.close()
        await server.wait_closed()
        await model.stop()


def test_shared_realtime_matches_pinned_server(tmp_path, quiet, signed_in):  # noqa: F811
    pin, pin_requests, pin_events = asyncio.run(
        run_server(tmp_path / "pin", binary("codex"), "reference", exchange)
    )
    release, release_requests, release_events = asyncio.run(
        run_server(tmp_path / "on", binary("ragon"), "on", exchange)
    )
    assert release == pin
    for requests, events in [(pin_requests, pin_events), (release_requests, release_events)]:
        assert len(requests) == 1
        assert events[0]["type"] == "session.update"
        assert any(e.get("audio") == AUDIO["data"] for e in events)
        bodies = [json.dumps(e) for e in events if e["type"] == "conversation.item.create"]
        assert any(TEXT_INPUT in body for body in bodies)
        assert any(SPEECH_INPUT in body for body in bodies)
        assert any(e["type"] == "response.create" for e in events)


async def expect_off(port):
    for experimental in (False, True):
        rpc = await setup_rpc(port, experimental)
        try:
            thread = (await rpc.call("thread/start", {}))["result"]["thread"]["id"]
            start = {"threadId": thread, "outputModality": "audio", "includeStartupContext": False}
            for method, params in [
                ("start", start),
                ("listVoices", {}),
                ("appendAudio", {"threadId": thread, "audio": AUDIO}),
                ("appendText", {"threadId": thread, "text": TEXT_INPUT, "role": "user"}),
                ("appendSpeech", {"threadId": thread, "text": SPEECH_INPUT}),
                ("stop", {"threadId": thread}),
            ]:
                response = await rpc.call(METHOD + method, params)
                assert response["error"]["code"] == -32600, response
                message = response["error"]["message"]
                expected = (
                    "Remote realtime is disabled"
                    if experimental
                    else f"{METHOD}{method} requires experimentalApi capability"
                )
                assert message == expected, response
        finally:
            await rpc.close()


def test_shared_realtime_stays_off(tmp_path, quiet, signed_in):  # noqa: F811
    _, requests, events = asyncio.run(
        run_server(tmp_path / "off", binary("ragon"), "off", expect_off)
    )
    assert requests == events == []
