"""Loopback conformance proof for the shared realtime RPC lifecycle."""

import asyncio
import contextlib
import json
import math
import socket
import tempfile
from array import array
from email import policy
from email.parser import BytesParser
from pathlib import Path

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
LIVE_CALL = b"/v1/live"
LIVE_SIDEBAND = b"/v1/live/rtc_fixture"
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


def make_peer():
    # The installed-binary proof runner installs aiortc in its disposable venv.
    from aiortc import AudioStreamTrack, RTCConfiguration, RTCPeerConnection

    class Tone(AudioStreamTrack):
        async def recv(self):
            audio = await super().recv()
            samples = array(
                "h", (int(8000 * math.sin(i * math.pi / 10)) for i in range(audio.samples))
            )
            audio.planes[0].update(samples.tobytes())
            return audio

    peer = RTCPeerConnection(RTCConfiguration(iceServers=[]))
    peer.addTrack(Tone())
    received = asyncio.get_running_loop().create_future()
    peer.on("track", received.set_result)
    return peer, received


async def hear(received):
    track = await asyncio.wait_for(received, timeout=5)
    for _ in range(10):
        audio = await asyncio.wait_for(track.recv(), timeout=5)
        samples = array("h", bytes(audio.planes[0])[: audio.samples * 2])
        if max(map(abs, samples)) > 100:
            return
    pytest.fail("WebRTC decoded only silence")


class RealtimeProvider:
    def __init__(self):
        self.events = []
        self.requests = []
        self.authorization = []
        self.closed = asyncio.Event()
        self.error = None
        self.peer = self.received = None
        self.offer = self.answer = None

    async def create_call(self, reader, writer, headers):
        from aiortc import RTCSessionDescription

        body = await reader.readexactly(int(headers[b"content-length"]))
        message = BytesParser(policy=policy.default).parsebytes(
            b"Content-Type:" + headers[b"content-type"] + b"\r\n\r\n" + body
        )
        parts = {
            part.get_param("name", header="content-disposition"): part.get_payload(decode=True)
            for part in message.iter_parts()
        }
        session = json.loads(parts["session"])
        assert session["delegation"]["type"] == "client"
        self.offer = parts["sdp"].decode()
        self.peer, self.received = make_peer()
        await self.peer.setRemoteDescription(RTCSessionDescription(sdp=self.offer, type="offer"))
        await self.peer.setLocalDescription(await self.peer.createAnswer())
        self.answer = self.peer.localDescription.sdp
        answer = self.answer.encode()
        writer.write(
            b"HTTP/1.1 201 Created\r\nLocation: "
            + LIVE_SIDEBAND
            + b"\r\nContent-Type: application/sdp\r\nConnection: close\r\nContent-Length: "
            + str(len(answer)).encode()
            + b"\r\n\r\n"
            + answer
        )
        await writer.drain()

    async def upgrade(self, writer, headers):
        assert headers[b"upgrade"].strip().lower() == b"websocket"
        writer.write(
            b"HTTP/1.1 101 Switching Protocols\r\nUpgrade: websocket\r\n"
            b"Connection: Upgrade\r\nSec-WebSocket-Accept: "
            + accept_key(headers[b"sec-websocket-key"].strip())
            + b"\r\n\r\n"
        )
        await writer.drain()

    async def serve(self, reader, writer):
        websocket = False
        try:
            head = (await reader.readuntil(b"\r\n\r\n")).split(b"\r\n")
            method, target, _ = head[0].split()
            path = target.split(b"?", 1)[0]
            self.requests.append((method, path))
            headers = dict(line.split(b":", 1) for line in head[1:] if line)
            headers = {key.lower(): value for key, value in headers.items()}
            self.authorization.append(b"authorization" in headers)
            if (method, path) == (b"POST", LIVE_CALL):
                await self.create_call(reader, writer, headers)
                return
            assert method == b"GET" and path in (LIVE_SIDEBAND, b"/v1/realtime"), head[0]
            await self.upgrade(writer, headers)
            websocket = True

            await self.exchange_frames(reader, writer, path)
        except (asyncio.IncompleteReadError, ConnectionError):
            pass
        except (AssertionError, KeyError, ValueError) as exc:
            self.error = exc
        finally:
            writer.close()
            with contextlib.suppress(ConnectionError):
                await writer.wait_closed()
            if websocket:
                self.closed.set()

    async def exchange_frames(self, reader, writer, path):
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
            if event["type"] == "input_audio.append":
                response = {
                    "type": "input_transcript.added",
                    "item": {"text": TRANSCRIPT},
                }
            if path == LIVE_SIDEBAND and SPEECH_INPUT in payload.decode():
                response = {"type": "output_audio.delta", "audio": "AQID"}
            if response:
                writer.write(frame(TEXT, json.dumps(response).encode(), masked=False))
                await writer.drain()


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


async def exchange(port, provider, version):
    rpc = await setup_rpc(port, experimental=True)
    peer = None
    try:
        voices = await result(rpc, "listVoices", {})
        assert "alloy" in voices["voices"]["v2"]
        thread = (await rpc.call("thread/start", {}))["result"]["thread"]["id"]
        params = {"threadId": thread}
        start = {
            **params,
            "version": version,
            "outputModality": "audio",
            "includeStartupContext": False,
        }
        if version == "v3":
            peer, received = make_peer()
            peer.createDataChannel("oai-events")
            await peer.setLocalDescription(await peer.createOffer())
            start.update(
                clientManagedHandoffs=True,
                transport={"type": "webrtc", "sdp": peer.localDescription.sdp},
            )
        started_reply = await result(rpc, "start", start)
        started = await notification(rpc, "started", thread)
        assert started["version"] == version
        assert started["realtimeSessionId"] == thread
        started["realtimeSessionId"] = "<thread>"
        if peer is not None:
            from aiortc import RTCSessionDescription

            sdp = await notification(rpc, "sdp", thread)
            assert sdp["sdp"] == provider.answer
            assert provider.offer == peer.localDescription.sdp
            await peer.setRemoteDescription(RTCSessionDescription(sdp=sdp["sdp"], type="answer"))
            await asyncio.gather(hear(received), hear(provider.received))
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
        if peer is not None:
            await peer.close()
        await rpc.close()


async def run_server(tmp_path, executable, mode, scenario):
    home = tmp_path / "home"
    home.mkdir(parents=True)
    provider = RealtimeProvider()
    decoy = RealtimeProvider()
    server = await asyncio.start_server(provider.serve, LOOPBACK, 0, family=socket.AF_INET)
    alternative = await asyncio.start_server(decoy.serve, LOOPBACK, 0, family=socket.AF_INET)
    model = await MockModel().start()
    provider_port = server.sockets[0].getsockname()[1]
    thread_port = provider_port if mode == "reference" else alternative.sockets[0].getsockname()[1]
    prepare(home, model.port, "never")
    config = home / "codex" / "config.toml"
    config.write_text(
        f'experimental_realtime_ws_base_url = "http://{LOOPBACK}:{thread_port}/v1"\n'
        f'experimental_realtime_webrtc_call_base_url = "http://{LOOPBACK}:{thread_port}/v1"\n'
        + config.read_text(),
        encoding="utf-8",
    )
    # Stock needs a synthetic key for v2. Release must never send it to the primary.
    (home / "codex" / "auth.json").write_text(
        json.dumps({"auth_mode": "apikey", "OPENAI_API_KEY": "fixture"}), encoding="utf-8"
    )
    prefix = ()
    if mode != "reference":
        prefix = ("env", f"RAGON_SHARED_REALTIME_PORT={provider_port if mode == 'on' else 0}")

    async def against_gate(gate_port, _app):
        receipt = await scenario(gate_port, provider)
        if mode in {"reference", "on"}:
            await asyncio.wait_for(provider.closed.wait(), timeout=5)
        return receipt

    try:
        with tempfile.TemporaryDirectory(prefix="rt-") as directory:
            sock = Path(directory) / "g.sock"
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
        if mode != "reference":
            assert not any(provider.authorization)
        return receipt, provider.requests, provider.events
    finally:
        server.close()
        alternative.close()
        await asyncio.gather(server.wait_closed(), alternative.wait_closed())
        for endpoint in (provider, decoy):
            if endpoint.peer is not None:
                await endpoint.peer.close()
        await model.stop()
        assert decoy.requests == [], decoy.requests
        assert provider.error is None, provider.error


@pytest.mark.parametrize("version", ["v2", "v3"])
def test_shared_realtime_matches_pinned_server(tmp_path, quiet, signed_in, monkeypatch, version):  # noqa: F811
    pin_binary = binary("codex")
    release_binary = binary("ragon")
    if version == "v3":
        import aioice.ice

        monkeypatch.setattr(
            aioice.ice, "get_host_addresses", lambda **_: [socket.gethostbyname(LOOPBACK)]
        )

    async def scenario(port, provider):
        return await exchange(port, provider, version)

    pin, pin_requests, pin_events = asyncio.run(
        run_server(tmp_path / "pin", pin_binary, "reference", scenario)
    )
    release, release_requests, release_events = asyncio.run(
        run_server(tmp_path / "on", release_binary, "on", scenario)
    )
    assert release == pin
    # The provider hears the same from both, up to the end of the call.
    assert [event["type"] for event in release_events] == [event["type"] for event in pin_events]
    for requests, events in [(pin_requests, pin_events), (release_requests, release_events)]:
        expected = (
            [(b"POST", LIVE_CALL), (b"GET", LIVE_SIDEBAND)]
            if version == "v3"
            else [(b"GET", b"/v1/realtime")]
        )
        assert requests == expected
        kinds = [event["type"] for event in events]
        if version == "v3":
            assert "session.update" not in kinds
            assert "input_audio.append" in kinds
        else:
            assert kinds[0] == "session.update"
            assert "response.create" in kinds
        assert any(e.get("audio") == AUDIO["data"] for e in events)
        bodies = [json.dumps(e) for e in events]
        assert any(TEXT_INPUT in body for body in bodies)
        assert any(SPEECH_INPUT in body for body in bodies)


async def expect_off(port, _provider):
    for experimental in (False, True):
        rpc = await setup_rpc(port, experimental)
        try:
            thread = (await rpc.call("thread/start", {}))["result"]["thread"]["id"]
            start = {"threadId": thread, "outputModality": "audio", "includeStartupContext": False}
            for method, params in [
                ("start", start),
                (
                    "start",
                    {**start, "transport": {"type": "webrtc", "sdp": "unused"}, "version": "v3"},
                ),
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
