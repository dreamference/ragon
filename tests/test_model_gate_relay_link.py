"""The relay's WSS link on the primary (specs/DREAMFERENCE_RAGON_REMOTE_SESSIONS.md §7.4, RS3).

A scripted host speaks Codex's envelopes (`remote_control/protocol.rs`, `websocket.rs`,
`client_tracker.rs`, `segment.rs`) over an in-memory socket, or over the router's `WsLink` on a
loopback socket; controllers are `EnvelopeLink`s. The registry is the real `RelayHosts` with a
stand-in account lookup. No model. Without the change none of this exists, so each test fails on
the parent commit.
"""

import asyncio
import base64
import itertools
import json
from unittest.mock import Mock

import pytest

from dreamference.vllm_server import model_gate_relay as relay
from dreamference.vllm_server import model_gate_relay_link as mgl
from dreamference.vllm_server import model_gate_router as router

ACCOUNTS = {
    "tok-ann": relay.RelayAccount("u-ann", "ann"),
    "tok-bob": relay.RelayAccount("u-bob", "bob"),
}
ENROLL = "/backend-api/wham/remote/control/server/enroll"


class Clock:
    def __init__(self):
        self.t = 1_800_000_000.0

    def __call__(self):
        return self.t


class Side:
    """The relay's end of an in-memory host socket; the test drives the other end."""

    def __init__(self):
        self.to_host = asyncio.Queue()
        self.to_relay = asyncio.Queue()
        self.closed = False

    async def send(self, message):
        if self.closed:
            raise ConnectionError("closed")
        await asyncio.sleep(0)  # a real socket yields: let other sends try to cut in
        await self.to_host.put(json.loads(json.dumps(message)))

    async def recv(self):
        return await self.to_relay.get()

    async def close(self):
        self.closed = True
        self.to_relay.put_nowait(None)

    async def sent(self):
        return await asyncio.wait_for(self.to_host.get(), 1)

    def drained(self):
        items = []
        while not self.to_host.empty():
            items.append(self.to_host.get_nowait())
        return items


class World:
    async def setup(self, owner="tok-ann", installation="inst-1"):
        self.clock = Clock()

        async def identify(bearer):
            return ACCOUNTS.get(bearer)

        self.hosts = relay.RelayHosts(identify, now=self.clock)
        self.hub = mgl.RelayHub(self.hosts, now=self.clock)
        self.enrolled = await self.enroll(owner, installation)
        self.host = self.hosts.hosts[self.enrolled["server_id"]]
        return self

    async def enroll(self, bearer, installation):
        body = {
            "name": "n",
            "os": "linux",
            "arch": "a",
            "app_server_version": "v",
            "installation_id": installation,
        }
        headers = [
            (b"authorization", f"Bearer {bearer}".encode()),
            (b"x-codex-installation-id", installation.encode()),
        ]
        status, answer = await self.hosts.handle("POST", ENROLL, headers, json.dumps(body).encode())
        assert status == 200
        return answer

    def headers(self, enrolled=None, cursor=None, version="3"):
        enrolled = enrolled or self.enrolled
        headers = [
            (b"authorization", f"Bearer {enrolled['remote_control_token']}".encode()),
            (b"x-codex-server-id", enrolled["server_id"].encode()),
            (b"x-codex-name", base64.b64encode(b"laptop")),
            (b"x-codex-protocol-version", version.encode()),
            (b"x-codex-installation-id", b"inst-1"),
            (b"x-codex-host-device-kind", b"desktop"),
        ]
        if cursor is not None:
            headers.append((b"x-codex-subscribe-cursor", cursor.encode()))
        return headers

    async def link(self, cursor=None, host=None, enrolled=None):
        side = Side()
        host = host or self.host
        task = asyncio.create_task(self.hub.serve_host(host, side, self.headers(enrolled, cursor)))
        await asyncio.sleep(0.05)
        side.task = task
        return side


def run(body):
    async def main():
        world = await World().setup()
        await body(world)

    asyncio.run(main())


def server_message(stream, seq, message):
    return {
        "type": "server_message",
        "message": message,
        "client_id": stream.client_id,
        "stream_id": stream.stream_id,
        "seq_id": seq,
    }


async def recv(link):
    return await asyncio.wait_for(link.recv(), 1)


def test_handshake_answers_as_codex_expects():
    async def body(w):
        status, _, host = w.hub.handshake(w.headers())
        assert status == 101 and host is w.host
        assert w.hub.handshake(w.headers(version="2"))[0] == 400
        unknown = {**w.enrolled, "server_id": "srv_gone"}
        assert w.hub.handshake(w.headers(unknown))[:2] == (
            404,
            {"detail": "Remote app server not found"},
        )
        wrong = {**w.enrolled, "remote_control_token": "nope"}
        assert w.hub.handshake(w.headers(wrong))[0] == 401
        assert w.hub.handshake(w.headers()[1:])[0] == 401
        w.clock.t += relay.TOKEN_TTL_S
        assert w.hub.handshake(w.headers())[0] == 401

    run(body)


def test_only_the_owner_drives_a_linked_host():
    async def body(w):
        with pytest.raises(ConnectionError):
            w.hub.open_stream(w.host, "u-ann", mgl.DRIVE)
        side = await w.link()
        assert w.hosts.linked_host("u-ann") is w.host and w.host.device_kind == "desktop"
        for account, access in (("u-ann", "watch"), ("u-ann", "refuse"), ("u-bob", mgl.DRIVE)):
            with pytest.raises(PermissionError):
                w.hub.open_stream(w.host, account, access)
        with pytest.raises(PermissionError):
            w.hub.open_stream(w.host, "u-ann", mgl.DRIVE, client_id="cli_unpaired")
        await side.close()
        await side.task
        assert w.hosts.linked_host("u-ann") is None

    run(body)


def test_messages_carry_seq_and_cursor_and_replays_are_dropped():
    async def body(w):
        side = await w.link()
        link = w.hub.open_stream(w.host, "u-ann", mgl.DRIVE)
        stream = link.stream
        await link.send({"id": 1, "method": "initialize", "params": {}})
        sent = await side.sent()
        assert sent == {
            "type": "client_message",
            "message": {"id": 1, "method": "initialize", "params": {}},
            "client_id": stream.client_id,
            "stream_id": stream.stream_id,
            "seq_id": 1,
            "cursor": "1",
        }
        await side.to_relay.put(server_message(stream, 1, {"id": 1, "result": {}}))
        assert await recv(link) == {"id": 1, "result": {}}
        assert await side.sent() == {
            "type": "ack",
            "client_id": stream.client_id,
            "stream_id": stream.stream_id,
            "seq_id": 1,
        }
        await side.to_relay.put(server_message(stream, 1, {"id": 1, "result": {}}))
        assert (await side.sent())["type"] == "ack"
        assert link.stream.queue.empty()

    run(body)


def test_large_messages_are_chunked_both_ways():
    async def body(w):
        side = await w.link()
        link = w.hub.open_stream(w.host, "u-ann", mgl.DRIVE)
        stream = link.stream
        big = {"id": 2, "method": "turn/start", "params": {"text": "x" * 400_000}}
        await link.send(big)
        chunks = side.drained()
        assert len(chunks) > 1 and {c["type"] for c in chunks} == {"client_message_chunk"}
        assert all(len(json.dumps(c).encode()) <= mgl.SEGMENT_MAX_BYTES for c in chunks)
        assert {c["seq_id"] for c in chunks} == {1} and [c["segment_id"] for c in chunks] == list(
            range(len(chunks))
        )
        raw = b"".join(base64.b64decode(c["message_chunk_base64"]) for c in chunks)
        assert json.loads(raw) == big and chunks[0]["message_size_bytes"] == len(raw)
        answer = json.dumps({"id": 2, "result": {"text": "y" * 250_000}}).encode()
        parts = [answer[i : i + 100_000] for i in range(0, len(answer), 100_000)]
        for index, part in enumerate(parts):
            chunk = {
                "type": "server_message_chunk",
                "segment_id": index,
                "segment_count": len(parts),
                "message_size_bytes": len(answer),
                "message_chunk_base64": base64.b64encode(part).decode(),
                "client_id": stream.client_id,
                "stream_id": stream.stream_id,
                "seq_id": 1,
            }
            await side.to_relay.put(chunk)
        assert await recv(link) == json.loads(answer)
        acks = [await side.sent() for _ in parts]
        assert [a.get("segment_id") for a in acks] == list(range(len(parts)))

    run(body)


def test_chunk_decoder_recursion_failure_closes_only_its_stream(monkeypatch):
    async def body(w):
        side = await w.link()
        link = w.hub.open_stream(w.host, "u-ann", mgl.DRIVE)
        stream = link.stream
        raw = b'{"id":1}'
        decoder = Mock(wraps=json)
        decoder.loads.side_effect = RecursionError
        with monkeypatch.context() as patch:
            patch.setattr(mgl, "json", decoder)
            await w.hub.from_host(
                w.host.server_id,
                side,
                {
                    "type": "server_message_chunk",
                    "segment_id": 0,
                    "segment_count": 1,
                    "message_size_bytes": len(raw),
                    "message_chunk_base64": base64.b64encode(raw).decode(),
                    "client_id": stream.client_id,
                    "stream_id": stream.stream_id,
                    "seq_id": 1,
                },
            )
        decoder.loads.assert_called_once_with(raw)
        assert await recv(link) is None
        assert [(await side.sent())["type"] for _ in range(2)] == ["ack", "client_closed"]
        assert w.hosts.linked_host("u-ann") is w.host
        await side.close()
        await side.task

    run(body)


def test_a_chunk_out_of_order_closes_the_stream():
    async def body(w):
        side = await w.link()
        link = w.hub.open_stream(w.host, "u-ann", mgl.DRIVE)
        stream = link.stream
        bad = {
            "type": "server_message_chunk",
            "segment_id": 1,
            "segment_count": 2,
            "message_size_bytes": 10,
            "message_chunk_base64": "AAAA",
            "client_id": stream.client_id,
            "stream_id": stream.stream_id,
            "seq_id": 1,
        }
        await side.to_relay.put(bad)
        assert await recv(link) is None
        assert (await side.sent())["type"] == "client_closed"
        with pytest.raises(ConnectionError):
            await link.send({"method": "initialized"})

    run(body)


@pytest.mark.parametrize(
    ("text", "size", "count"),
    [
        (base64.b64encode(b'{"id":1}').decode(), 99, 1),
        (base64.b64encode(b'{"id":1}').decode(), 3, 2),  # refused before its last chunk arrives
        ("eyJp@ZCI6MX0=", 8, 1),  # a lenient decoder drops the "@" and reads {"id":1}
        (base64.b64encode(b"{not json").decode(), 9, 1),
        (base64.b64encode(b"[1]").decode(), 3, 1),
    ],
    ids=["short", "long", "not-base64", "not-json", "not-an-object"],
)
def test_a_damaged_chunked_message_closes_its_stream_and_no_other(text, size, count):
    async def body(w):
        side = await w.link()
        link = w.hub.open_stream(w.host, "u-ann", mgl.DRIVE)
        other = w.hub.open_stream(w.host, "u-ann", mgl.DRIVE)
        stream = link.stream
        await side.to_relay.put(
            {
                "type": "server_message_chunk",
                "segment_id": 0,
                "segment_count": count,
                "message_size_bytes": size,
                "message_chunk_base64": text,
                "client_id": stream.client_id,
                "stream_id": stream.stream_id,
                "seq_id": 1,
            }
        )
        assert await recv(link) is None
        while (told := await side.sent())["type"] == "ack":
            pass
        assert (told["type"], told["stream_id"]) == ("client_closed", stream.stream_id)
        await other.send({"method": "initialized"})
        assert (await side.sent())["stream_id"] == other.stream.stream_id

    run(body)


def test_a_host_that_comes_back_gets_the_messages_after_its_cursor():
    async def body(w):
        side = await w.link()
        link = w.hub.open_stream(w.host, "u-ann", mgl.DRIVE)
        await link.send({"id": 1, "method": "a"})
        await link.send({"id": 2, "method": "b"})
        side.drained()
        await side.close()
        await side.task
        await link.send({"id": 3, "method": "c"})
        again = await w.link(cursor="1")
        replayed = again.drained()
        assert [(e["seq_id"], e["cursor"], e["message"]["method"]) for e in replayed] == [
            (2, "2", "b"),
            (3, "3", "c"),
        ]
        fresh = await w.link()
        assert await recv(link) is None and not w.hub.log[w.host.server_id]
        assert again.closed and not fresh.closed

    run(body)


def test_pong_unknown_closes_and_keepalive_pings():
    async def body(w):
        side = await w.link()
        link = w.hub.open_stream(w.host, "u-ann", mgl.DRIVE)
        stream = link.stream
        await w.hub.keepalive()
        assert await side.sent() == {
            "type": "ping",
            "client_id": stream.client_id,
            "stream_id": stream.stream_id,
        }
        pong = {
            "type": "pong",
            "status": "active",
            "client_id": stream.client_id,
            "stream_id": stream.stream_id,
            "seq_id": 1,
        }
        await side.to_relay.put(pong)
        assert (await side.sent())["type"] == "ack"
        await side.to_relay.put({**pong, "status": "unknown"})
        assert await recv(link) is None

    run(body)


def test_close_revoke_and_a_dropped_host_end_streams():
    async def body(w):
        side = await w.link()
        mine = w.hub.open_stream(w.host, "u-ann", mgl.DRIVE)
        await mine.close()
        assert await side.sent() == {
            "type": "client_closed",
            "client_id": mine.stream.client_id,
            "stream_id": mine.stream.stream_id,
        }
        token = w.enrolled["remote_control_token"]
        _, pair = await w.hosts.handle(
            "POST",
            relay.PREFIX + "server/pair",
            [(b"authorization", f"Bearer {token}".encode())],
            b"{}",
        )
        claim = json.dumps({"pairing_code": pair["pairing_code"]}).encode()
        _, paired = await w.hosts.handle(
            "POST", relay.CLAIM_PATH, [(b"authorization", b"Bearer tok-ann")], claim
        )
        phone = w.hub.open_stream(w.host, "u-ann", mgl.DRIVE, client_id=paired["client_id"])
        path = f"{relay.PREFIX}environments/{w.host.environment_id}/clients/{paired['client_id']}"
        assert (await w.hosts.handle("DELETE", path, [(b"authorization", b"Bearer tok-ann")], b""))[
            0
        ] == 200
        assert await recv(phone) is None
        assert (await side.sent())["type"] == "client_closed"
        other = w.hub.open_stream(w.host, "u-ann", mgl.DRIVE)
        await w.enroll("tok-ann", "inst-1")
        assert await recv(other) is None
        await asyncio.wait_for(side.task, 1)
        assert side.closed

    run(body)


async def paired_phone(w):
    token = w.enrolled["remote_control_token"]
    _, pair = await w.hosts.handle(
        "POST",
        relay.PREFIX + "server/pair",
        [(b"authorization", f"Bearer {token}".encode())],
        b"{}",
    )
    claim = json.dumps({"pairing_code": pair["pairing_code"]}).encode()
    _, paired = await w.hosts.handle(
        "POST", relay.CLAIM_PATH, [(b"authorization", b"Bearer tok-ann")], claim
    )
    phone = w.hub.open_stream(w.host, "u-ann", mgl.DRIVE, client_id=paired["client_id"])
    return phone, paired["client_id"]


def test_a_client_revoked_while_its_host_is_down_never_has_its_queued_message_run():
    async def body(w):
        side = await w.link()
        phone, client_id = await paired_phone(w)
        await phone.send({"id": 1, "method": "initialize"})
        side.drained()  # the host processed cursor 1
        await side.close()
        await side.task  # the host's link drops
        await phone.send({"id": 2, "method": "command/exec", "params": {"cmd": "x"}})
        path = f"{relay.PREFIX}environments/{w.host.environment_id}/clients/{client_id}"
        assert (await w.hosts.handle("DELETE", path, [(b"authorization", b"Bearer tok-ann")], b""))[
            0
        ] == 200
        await asyncio.sleep(0.05)
        again = await w.link(cursor="1")  # back within the grace
        assert again.drained() == [
            {
                "type": "client_closed",
                "client_id": client_id,
                "stream_id": phone.stream.stream_id,
            }
        ]

    run(body)


def test_a_stream_closed_while_its_host_is_down_is_not_replayed_and_is_closed_on_return():
    async def body(w):
        side = await w.link()
        mine = w.hub.open_stream(w.host, "u-ann", mgl.DRIVE)
        kept = w.hub.open_stream(w.host, "u-ann", mgl.DRIVE)
        await mine.send({"id": 1, "method": "initialize"})
        side.drained()
        await side.close()
        await side.task
        await mine.send({"id": 2, "method": "turn/start"})
        await kept.send({"id": 3, "method": "thread/list"})
        await mine.close()
        again = await w.link(cursor="1")
        sent = [
            (e["type"], e["stream_id"], e.get("message", {}).get("id")) for e in again.drained()
        ]
        assert sent == [
            ("client_message", kept.stream.stream_id, 3),
            ("client_closed", mine.stream.stream_id, None),
        ]

    run(body)


def test_a_host_back_without_a_cursor_and_an_empty_log_loses_its_streams_at_once():
    async def body(w):
        side = await w.link()
        quiet = w.hub.open_stream(w.host, "u-ann", mgl.DRIVE)  # nothing sent: the log is empty
        await side.close()
        await side.task
        again = await w.link()  # a new host process: no cursor
        assert await recv(quiet) is None
        assert again.drained() == []

    run(body)


def test_detached_streams_wait_then_close():
    async def body(w):
        side = await w.link()
        link = w.hub.open_stream(w.host, "u-ann", mgl.DRIVE)
        link.detach()
        await side.to_relay.put(server_message(link.stream, 1, {"method": "turn/completed"}))
        await side.sent()
        assert w.hub.reattach(w.host.server_id, "u-bob", link.stream.stream_id) is None
        back = w.hub.reattach(w.host.server_id, "u-ann", link.stream.stream_id)
        assert await recv(back) == {"method": "turn/completed"}
        back.detach()
        w.clock.t += mgl.DETACHED_S
        await w.hub.keepalive()
        assert (await side.sent())["type"] == "client_closed"
        assert w.hub.reattach(w.host.server_id, "u-ann", link.stream.stream_id) is None

    run(body)


def test_a_host_reaches_only_its_own_streams_and_down_hosts_expire():
    async def body(w):
        side = await w.link()
        link = w.hub.open_stream(w.host, "u-ann", mgl.DRIVE)
        await link.send({"method": "initialized"})
        second = await w.enroll("tok-ann", "inst-2")
        other = await w.link(host=w.hosts.hosts[second["server_id"]], enrolled=second)
        await other.to_relay.put(server_message(link.stream, 1, {"method": "forged"}))
        assert (await other.sent())["type"] == "ack"
        assert link.stream.queue.empty()
        await side.close()
        await side.task
        w.clock.t += mgl.HOST_GRACE_S
        await w.hub.keepalive()
        assert await recv(link) is None and w.host.server_id not in w.hub.log

    run(body)


def test_a_stream_that_falls_too_far_behind_closes(monkeypatch):
    monkeypatch.setattr(mgl, "MAX_QUEUED", 2)

    async def body(w):
        side = await w.link()
        link = w.hub.open_stream(w.host, "u-ann", mgl.DRIVE)
        for seq in (1, 2, 3):
            await side.to_relay.put(server_message(link.stream, seq, {"method": f"m{seq}"}))
        # The host has taken all three before the controller reads: each is acked and the third
        # closed the stream. A reader that starts earlier (the hub had no turn on a loaded machine)
        # empties the queue under it, the third message fits and nothing is closed.
        told = [await side.sent() for _ in range(4)]
        assert [(e["type"], e.get("seq_id")) for e in told] == [
            ("ack", 1),
            ("ack", 2),
            ("ack", 3),
            ("client_closed", None),
        ]
        assert [await recv(link), await recv(link), await recv(link)] == [
            {"method": "m1"},
            {"method": "m2"},
            None,
        ]

    run(body)


def test_envelopes_cross_a_real_websocket():
    async def body(w):
        accepted = asyncio.get_running_loop().create_future()

        async def serve(reader, writer):
            accepted.set_result(router.WsLink(reader, writer, server_side=True))

        server = await asyncio.start_server(serve, "127.0.0.1", 0)
        port = server.sockets[0].getsockname()[1]
        reader, writer = await asyncio.open_connection("127.0.0.1", port)
        host_side = router.WsLink(reader, writer, server_side=False)
        relay_side = await accepted
        task = asyncio.create_task(w.hub.serve_host(w.host, relay_side, w.headers()))
        await asyncio.sleep(0)
        link = w.hub.open_stream(w.host, "u-ann", mgl.DRIVE)
        await link.send({"id": 1, "method": "initialize"})
        assert (await asyncio.wait_for(host_side.recv(), 1))["seq_id"] == 1
        writer.write(host_side.frame(0x9, b"hb"))
        await host_side.send(server_message(link.stream, 1, {"id": 1, "result": {}}))
        assert await recv(link) == {"id": 1, "result": {}}
        assert (await asyncio.wait_for(host_side.recv(), 1))["type"] == "ack"
        await host_side.close()
        await asyncio.wait_for(task, 1)
        server.close()

    run(body)


def test_a_host_holds_a_bounded_number_of_bytes(monkeypatch):
    monkeypatch.setattr(mgl, "MAX_HOST_BYTES", 100)

    async def body(w):
        side = await w.link()
        link = w.hub.open_stream(w.host, "u-ann", mgl.DRIVE)
        await side.to_relay.put(
            server_message(link.stream, 1, {"method": "m", "params": "x" * 200})
        )
        assert await recv(link) is None
        await asyncio.sleep(0.05)
        assert [e["type"] for e in side.drained()] == ["ack", "client_closed"]

    run(body)


def test_concurrent_sends_and_a_replay_keep_each_stream_in_order():
    async def body(w):
        side = await w.link()
        one = w.hub.open_stream(w.host, "u-ann", mgl.DRIVE)
        two = w.hub.open_stream(w.host, "u-ann", mgl.DRIVE)
        big = {"method": "turn/start", "params": {"text": "y" * 300_000}}
        await asyncio.gather(one.send(big), two.send(big), one.send({"id": 3, "method": "small"}))
        wire = [(e["stream_id"], e["seq_id"]) for e in side.drained()]
        runs = [key for key, _ in itertools.groupby(wire)]
        assert len(runs) == len(set(runs)) == 3
        await side.close()
        await side.task
        again, _ = await asyncio.gather(w.link(cursor="1"), one.send({"id": 4, "method": "later"}))
        seqs = [e["seq_id"] for e in again.drained() if e["stream_id"] == one.stream.stream_id]
        assert seqs == sorted(set(seqs)) and seqs[-1] == 3

    run(body)
