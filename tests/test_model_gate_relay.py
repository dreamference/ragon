"""Remote control through the primary (specs/DREAMFERENCE_RAGON_REMOTE_SESSIONS.md §7.4, T15).

A gate runs in this process on loopback. A stand-in for Codex's host (`Host`) speaks the v3
envelopes exactly as `app-server-transport/src/transport/remote_control/protocol.rs` defines them:
HTTPS enrol, refresh, pair and pair/status, then one outbound WebSocket with the headers Codex
sends. A stand-in controller (`Controller`) is any app-server client attached at the front door.
No network beyond loopback, no account service, no model, no real Codex.
"""

import asyncio
import base64
import contextlib
import json
import os
import ssl
import struct
import time

import pytest
from test_model_gate_session_ws import CLOSE, TEXT, frame, read_frame, status

from dreamference.remote.relay_forward import RelayForward
from dreamference.vllm_server import model_gate_relay as mgr
from dreamference.vllm_server.model_gate_auth import ModelGateAuth
from dreamference.vllm_server.model_gate_service import ModelGateService
from dreamference.vllm_server.model_gate_tls import ModelGateTls

ALICE, BOB = "sk-ragon-alice", "sk-ragon-bob"
USERS = {ALICE: "alice", BOB: "bob"}
BINARY = 0x2
INIT = {"id": 1, "method": "initialize", "params": {"clientInfo": {"name": "t"}}}
HOST_RESULT = {"userAgent": "stub", "codexHome": "/h"}


@pytest.fixture(autouse=True)
def accounts(monkeypatch):
    async def lookup(self, bearer):
        user = USERS.get(bearer)
        return {"name": user, "claims": None} if user else None

    monkeypatch.setattr(ModelGateAuth, "lookup", lookup)


@pytest.fixture(autouse=True)
def quiet(monkeypatch):
    lines: list[str] = []
    monkeypatch.setattr(ModelGateService, "log", classmethod(lambda cls, line: lines.append(line)))
    return lines


def run(coro):
    return asyncio.run(asyncio.wait_for(coro, 30))


async def until(check, seconds=5.0):
    end = time.monotonic() + seconds
    while time.monotonic() < end:
        if check():
            return
        await asyncio.sleep(0.01)
    raise AssertionError("condition not reached")


@contextlib.asynccontextmanager
async def gate_at(tmp_path, relay="on", tls=False, name="g"):
    """A gate with the relay on (or `relay` as the text of `relay.json`, or None for no file)."""
    state = tmp_path / f"state-{name}"
    state.mkdir()
    if relay == "on":
        (state / mgr.RELAY_FILE).write_text(json.dumps({"enabled": True}))
    elif relay is not None:
        (state / mgr.RELAY_FILE).write_text(relay)
    tls_dir, ca = None, None
    if tls:
        folder = ModelGateTls.ensure(tmp_path / f"tls-{name}", ["localhost"])
        gate_dir = tmp_path / f"gate-{name}"
        gate_dir.mkdir()
        assert ModelGateTls.stage(folder, gate_dir)
        tls_dir, ca = str(gate_dir / "tls"), str(folder / "ca.pem")
    gate = ModelGateService(
        ("127.0.0.1", 0),
        ("127.0.0.1", 9),
        str(state),
        tls_dir=tls_dir,
        app_server_socket=str(tmp_path / "none.sock"),
    )
    port = await gate.start()
    try:
        yield gate, port, state, ca
    finally:
        gate.server.close()


async def http(port, method, path, token=None, body=None, extra=None, ctx=None):  # noqa: PLR0913
    reader, writer = await asyncio.open_connection(
        "127.0.0.1", port, ssl=ctx, server_hostname="localhost" if ctx else None
    )
    payload = json.dumps(body).encode() if body is not None else b""
    lines = [f"{method} {path} HTTP/1.1", "Host: localhost", f"Content-Length: {len(payload)}"]
    if token:
        lines.append(f"Authorization: Bearer {token}")
    lines += [f"{k}: {v}" for k, v in (extra or {}).items()]
    writer.write(("\r\n".join(lines) + "\r\n\r\n").encode() + payload)
    await writer.drain()
    answer = await asyncio.wait_for(reader.read(), 5)
    writer.close()
    text = answer.split(b"\r\n\r\n", 1)[1] if b"\r\n\r\n" in answer else b""
    return status(answer), (json.loads(text) if text.startswith(b"{") else {})


def ws_request(path, headers):
    lines = [
        f"GET {path} HTTP/1.1",
        "Host: localhost",
        "Connection: Upgrade",
        "Upgrade: websocket",
        "Sec-WebSocket-Version: 13",
        "Sec-WebSocket-Key: dGhlIHNhbXBsZSBub25jZQ==",
    ]
    return ("\r\n".join(lines + [f"{k}: {v}" for k, v in headers.items()]) + "\r\n\r\n").encode()


async def open_ws(port, path, headers, ctx=None):
    reader, writer = await asyncio.open_connection(
        "127.0.0.1", port, ssl=ctx, server_hostname="localhost" if ctx else None
    )
    writer.write(ws_request(path, headers))
    await writer.drain()
    head = await asyncio.wait_for(reader.readuntil(b"\r\n\r\n"), 5)
    return reader, writer, head


class Host:
    """A stand-in for Codex's host: enrols, pairs, links, and answers like an app-server."""

    def __init__(self, port, bearer=ALICE, ctx=None, installation="inst-1", name="devbox"):
        self.port, self.bearer, self.ctx = port, bearer, ctx
        self.installation, self.name = installation, name
        self.server_id = self.token = None
        self.received: list[dict] = []
        self.closes: list[int] = []
        self.seq: dict[tuple, int] = {}
        self.writer = None
        self.task = None
        self.cursor = None
        self.autoreply = True

    async def call(self, route, token=None, body=None, extra=None):
        return await http(
            self.port,
            "POST",
            mgr.BASE_PATH + route,
            token or self.bearer,
            body,
            extra,
            self.ctx,
        )

    async def enroll(self, installation=None):
        installation = installation or self.installation
        code, doc = await self.call(
            "/enroll",
            body={
                "name": self.name,
                "os": "linux",
                "arch": "aarch64",
                "app_server_version": "0.158.0",
                "installation_id": installation,
            },
            extra={"x-codex-installation-id": installation},
        )
        assert code == 200, doc
        self.server_id, self.token = doc["server_id"], doc["remote_control_token"]
        self.environment_id, self.expires_at = doc["environment_id"], doc["expires_at"]
        return doc

    async def pair(self, manual=True):
        code, doc = await self.call("/pair", self.token, {"manual_code": manual})
        assert code == 200, doc
        return doc

    def headers(self, **override):
        values = {
            "x-codex-server-id": self.server_id,
            "x-codex-name": base64.b64encode(self.name.encode()).decode(),
            "x-codex-protocol-version": "3",
            "authorization": f"Bearer {self.token}",
            "x-codex-installation-id": self.installation,
        }
        values.update(override)
        return {k: v for k, v in values.items() if v is not None}

    async def link(self, cursor=None, **override):
        headers = self.headers(**override)
        if cursor is not None:
            headers["x-codex-subscribe-cursor"] = cursor
        reader, writer, head = await open_ws(self.port, mgr.SERVER_PATH, headers, self.ctx)
        assert head.startswith(b"HTTP/1.1 101 "), head
        self.writer = writer
        self.task = asyncio.ensure_future(self.read(reader, writer))
        return head

    async def read(self, reader, writer):
        try:
            while True:
                opcode, payload = await read_frame(reader)
                if opcode == CLOSE:
                    self.closes.append(struct.unpack("!H", payload[:2])[0] if payload else 1005)
                    return
                if opcode != TEXT:
                    continue
                envelope = json.loads(payload)
                self.received.append(envelope)
                self.cursor = envelope.get("cursor", self.cursor)
                if self.autoreply:
                    await self.answer(envelope)
        except (asyncio.IncompleteReadError, ConnectionError):
            return

    async def answer(self, envelope):
        message = envelope.get("message")
        if envelope["type"] != "client_message" or "id" not in message:
            return
        key = (envelope["client_id"], envelope["stream_id"])
        if message["method"] == "initialize":
            result = HOST_RESULT
        else:
            result = {"echo": message.get("params"), "stream": envelope["stream_id"]}
        await self.say(key, {"id": message["id"], "result": result})

    async def say(self, key, message, seq=None, chunked=False):
        if seq is None:
            seq = self.seq.get(key, 0)
            self.seq[key] = seq + 1
        client_id, stream_id = key
        base = {"client_id": client_id, "stream_id": stream_id, "seq_id": seq}
        if not chunked:
            events = [{"type": "server_message", "message": message}]
        else:
            raw = json.dumps(message).encode()
            events = [
                {
                    "type": "server_message_chunk",
                    "segment_id": i,
                    "segment_count": c,
                    "message_size_bytes": s,
                    "message_chunk_base64": part,
                }
                for i, c, s, part in mgr.chunks_of(raw)
            ]
        for event in events:
            await self.raw({**event, **base})

    async def raw(self, document):
        self.writer.write(frame(TEXT, json.dumps(document).encode(), masked=True))
        await self.writer.drain()

    def of_type(self, kind):
        return [e for e in self.received if e["type"] == kind]

    def messages(self):
        return [e["message"] for e in self.of_type("client_message")]

    async def drop(self):
        self.writer.close()
        if self.task:
            await asyncio.wait_for(self.task, 5)


class Controller:
    """Any app-server client attached at the front door."""

    def __init__(self, reader, writer, head):
        self.reader, self.writer, self.head = reader, writer, head

    @classmethod
    async def attach(cls, port, bearer=ALICE, ctx=None, extra=None):
        headers = {"authorization": f"Bearer {bearer}", **(extra or {})}
        return cls(*await open_ws(port, "/", headers, ctx))

    async def send(self, document):
        self.writer.write(frame(TEXT, json.dumps(document).encode(), masked=True))
        await self.writer.drain()

    async def recv(self):
        opcode, payload = await asyncio.wait_for(read_frame(self.reader), 5)
        return json.loads(payload) if opcode == TEXT else (opcode, payload)

    async def closed_with(self):
        opcode, payload = await asyncio.wait_for(read_frame(self.reader), 5)
        assert opcode == CLOSE, (opcode, payload)
        return struct.unpack("!H", payload[:2])[0]

    def drop(self):
        self.writer.close()

    async def initialize(self):
        await self.send(INIT)
        reply = await self.recv()
        await self.send({"method": "initialized"})
        return reply


async def paired_host(port, claim_at=None, **kwargs):
    """Enrols, pairs (the account claims at `claim_at`: port and TLS context) and links a host."""
    host = Host(port, **kwargs)
    await host.enroll()
    pairing = await host.pair()
    where, ctx = claim_at or (port, host.ctx)
    code, doc = await http(
        where, "POST", mgr.CLAIM_PATH, host.bearer, {"code": pairing["pairing_code"]}, None, ctx
    )
    assert code == 200, doc
    await host.link()
    return host


# -- off unless relay.json turns it on ---------------------------------------------------------------


def test_the_relay_does_not_exist_without_relay_json(tmp_path):
    async def go():
        async with gate_at(tmp_path, relay=None) as (_gate, port, state, _):
            code, _doc = await http(port, "POST", mgr.ENROLL_PATH, ALICE, {"name": "x"})
            ws_head = (await open_ws(port, mgr.SERVER_PATH, {"authorization": "Bearer x"}))[2]
            return code, ws_head, (state / mgr.HOSTS_FILE).exists()

    code, ws_head, written = run(go())
    assert code != 200
    assert not ws_head.startswith(b"HTTP/1.1 101 ")
    assert not written


def test_relay_off_in_the_file_is_the_same_as_no_file(tmp_path):
    async def go():
        async with gate_at(tmp_path, relay=json.dumps({"enabled": False})) as (_g, port, _s, _c):
            return await http(port, "POST", mgr.ENROLL_PATH, ALICE, {"name": "x"})

    assert run(go())[0] != 200


@pytest.mark.parametrize("text", ["not json", "[]", json.dumps({"enabled": "yes"})])
def test_an_unusable_relay_json_refuses_with_503_and_serves_no_host(tmp_path, text):
    async def go():
        async with gate_at(tmp_path, relay=text) as (_g, port, _s, _c):
            return (
                await http(port, "POST", mgr.ENROLL_PATH, ALICE, {"name": "x"}),
                (await Controller.attach(port)).head,
            )

    (code, doc), head = run(go())
    assert code == 503 and doc["error"]["code"] == "relay_unusable"
    assert head.startswith(b"HTTP/1.1 503 ")


def test_an_unreadable_host_file_refuses_enrolment_and_attach_with_503(tmp_path):
    async def go():
        async with gate_at(tmp_path) as (_g, port, state, _c):
            (state / mgr.HOSTS_FILE).write_text("{broken")
            return (
                (await http(port, "POST", mgr.ENROLL_PATH, ALICE, {}))[0],
                (await Controller.attach(port)).head,
            )

    code, head = run(go())
    assert code == 503 and head.startswith(b"HTTP/1.1 503 ")


def test_a_secondary_does_not_serve_the_relay(tmp_path):
    async def go():
        async with gate_at(tmp_path) as (_g, port, state, _c):
            (state / "placement.json").write_text(
                json.dumps(
                    {
                        "node_id": "S",
                        "role": "secondary",
                        "key": "00" * 32,
                        "primary": {
                            "node_id": "P",
                            "host": "127.0.0.1",
                            "port": 9,
                            "ca_file": "/none",
                            "server_name": "localhost",
                        },
                    }
                )
            )
            return await http(port, "POST", mgr.ENROLL_PATH, ALICE, {"name": "x"})

    assert run(go())[0] != 200


# -- the host's HTTPS calls (Codex's shapes) -------------------------------------------------------------


def test_enrol_answers_codexs_shape_and_stores_no_token(tmp_path, quiet):
    async def go():
        async with gate_at(tmp_path) as (_g, port, state, _c):
            host = Host(port)
            doc = await host.enroll()
            await host.link()
            return doc, (state / mgr.HOSTS_FILE)

    doc, hosts_file = run(go())
    assert doc["remote_control_token"] not in "\n".join(quiet) and ALICE not in "\n".join(quiet)
    assert set(doc) == {"server_id", "environment_id", "remote_control_token", "expires_at"}
    assert doc["expires_at"].endswith("Z") and "T" in doc["expires_at"]
    text = hosts_file.read_text()
    assert doc["remote_control_token"] not in text  # only its hash is kept
    assert doc["server_id"] in text
    assert oct(hosts_file.stat().st_mode & 0o777) == "0o600"


def test_enrol_needs_the_accounts_bearer_and_matching_installation(tmp_path):
    async def go():
        async with gate_at(tmp_path) as (_g, port, state, _c):
            body = {"name": "n", "installation_id": "i1"}
            ok = {"x-codex-installation-id": "i1"}
            return [
                (await http(port, "POST", mgr.ENROLL_PATH, None, body, ok))[0],
                (await http(port, "POST", mgr.ENROLL_PATH, "sk-bad", body, ok))[0],
                (await http(port, "POST", mgr.ENROLL_PATH, ALICE, body, None))[0],
                (
                    await http(
                        port,
                        "POST",
                        mgr.ENROLL_PATH,
                        ALICE,
                        body,
                        {"x-codex-installation-id": "i2"},
                    )
                )[0],
                (
                    await http(
                        port,
                        "POST",
                        mgr.ENROLL_PATH,
                        ALICE,
                        {"name": "", "installation_id": "i1"},
                        ok,
                    )
                )[0],
                (await http(port, "GET", mgr.ENROLL_PATH, ALICE))[0],
                (state / mgr.HOSTS_FILE).exists(),
            ]

    assert run(go()) == [401, 401, 400, 400, 400, 405, False]


def test_a_second_enrolment_of_one_installation_keeps_the_host_and_rotates_the_token(tmp_path):
    async def go():
        async with gate_at(tmp_path) as (_g, port, _s, _c):
            first, again = Host(port), Host(port)
            await first.enroll()
            await again.enroll()
            return first, again, await open_ws(port, mgr.SERVER_PATH, first.headers())

    first, again, old_link = run(go())
    assert first.server_id == again.server_id
    assert first.token != again.token
    assert old_link[2].startswith(b"HTTP/1.1 401 ")  # the old token no longer works


def test_refresh_is_for_the_enrolling_account_and_installation_only(tmp_path):
    async def go():
        async with gate_at(tmp_path) as (_g, port, _s, _c):
            host = Host(port)
            await host.enroll()
            body = {"server_id": host.server_id, "installation_id": "inst-1"}
            same = {"x-codex-installation-id": "inst-1"}
            return [
                (await http(port, "POST", mgr.REFRESH_PATH, BOB, body, same))[0],
                (
                    await http(
                        port,
                        "POST",
                        mgr.REFRESH_PATH,
                        ALICE,
                        body,
                        {"x-codex-installation-id": "other"},
                    )
                )[0],
                (
                    await http(
                        port, "POST", mgr.REFRESH_PATH, ALICE, {**body, "server_id": "srv_x"}, same
                    )
                )[0],
                (await http(port, "POST", mgr.REFRESH_PATH, ALICE, body, same)),
                host.token,
            ]

    wrong_account, wrong_install, unknown, (code, doc), old = run(go())
    assert (wrong_account, wrong_install, unknown, code) == (404, 404, 404, 200)
    assert doc["remote_control_token"] != old


def test_the_server_websocket_checks_token_server_id_installation_and_version(tmp_path):
    async def go():
        async with gate_at(tmp_path) as (gate, port, _s, _c):
            host = Host(port)
            await host.enroll()
            heads = {}
            for label, override in {
                "no token": {"authorization": None},
                "account bearer": {"authorization": f"Bearer {ALICE}"},
                "wrong server": {"x-codex-server-id": "srv_other"},
                "wrong installation": {"x-codex-installation-id": "elsewhere"},
                "old protocol": {"x-codex-protocol-version": "2"},
                "origin": {"origin": "https://evil.example"},
            }.items():
                heads[label] = (await open_ws(port, mgr.SERVER_PATH, host.headers(**override)))[2][
                    :12
                ]
            gate.relay.clock = lambda: time.time() + mgr.TOKEN_TTL_S + 1
            heads["expired"] = (await open_ws(port, mgr.SERVER_PATH, host.headers()))[2][:12]
            gate.relay.clock = time.time
            heads["good"] = await host.link()
            return heads

    heads = run(go())
    assert heads.pop("origin") == b"HTTP/1.1 403"
    assert heads.pop("good").startswith(b"HTTP/1.1 101 ")
    assert set(heads.values()) == {b"HTTP/1.1 401"} or set(heads.values()) <= {
        b"HTTP/1.1 401",
        b"HTTP/1.1 400",
    }


def test_pair_and_status_use_the_server_token_and_a_code_belongs_to_its_host(tmp_path):
    async def go():
        async with gate_at(tmp_path) as (_g, port, _s, _c):
            one, two = Host(port), Host(port, installation="inst-2")
            await one.enroll()
            await two.enroll()
            account_bearer = await one.call("/pair", ALICE, {"manual_code": False})
            pairing = await one.pair(manual=True)
            plain = await one.pair(manual=False)
            status_ = lambda host, **doc: host.call("/pair/status", host.token, doc)  # noqa: E731
            return (
                account_bearer[0],
                pairing,
                plain,
                await status_(one, pairing_code=pairing["pairing_code"]),
                await status_(one, manual_pairing_code=pairing["manual_pairing_code"].lower()),
                await status_(two, pairing_code=pairing["pairing_code"]),
                await status_(one, pairing_code="nope"),
                await one.call("/pair/status", ALICE, {"pairing_code": pairing["pairing_code"]}),
            )

    refused, pairing, plain, by_code, by_manual, foreign, unknown, by_account = run(go())
    assert refused == 401 and by_account[0] == 401
    assert set(pairing) == {
        "pairing_code",
        "manual_pairing_code",
        "server_id",
        "environment_id",
        "expires_at",
    }
    assert len(pairing["manual_pairing_code"]) == 9 and pairing["manual_pairing_code"][4] == "-"
    assert plain["manual_pairing_code"] is None
    assert by_code == (200, {"claimed": False}) and by_manual == (200, {"claimed": False})
    assert foreign[0] == 404 and unknown[0] == 404


def test_a_pairing_code_ends_after_its_time_and_there_are_few_at_once(tmp_path):
    async def go():
        async with gate_at(tmp_path) as (gate, port, _s, _c):
            host = Host(port)
            await host.enroll()
            first = await host.pair(manual=False)
            for _ in range(mgr.PAIR_PENDING_MAX):
                await host.pair(manual=False)
            crowded = await host.call(
                "/pair/status", host.token, {"pairing_code": first["pairing_code"]}
            )
            last = await host.pair(manual=False)
            gate.relay.clock = lambda: time.time() + mgr.PAIR_TTL_S + 1
            late = await host.call(
                "/pair/status", host.token, {"pairing_code": last["pairing_code"]}
            )
            return crowded[0], late[0]

    assert run(go()) == (404, 404)


# -- the account's calls: claim, list, revoke -----------------------------------------------------


def test_only_the_enrolling_account_claims_and_wrong_codes_lock_it_out(tmp_path):
    async def go():
        async with gate_at(tmp_path) as (_g, port, _s, _c):
            host = Host(port)
            await host.enroll()
            pairing = await host.pair()
            claim = lambda who, code: http(port, "POST", mgr.CLAIM_PATH, who, {"code": code})  # noqa: E731
            stranger = await claim(BOB, pairing["pairing_code"])
            misses = [(await claim(ALICE, f"wrong{n}"))[0] for n in range(mgr.CLAIM_FAILURES_MAX)]
            locked = await claim(ALICE, pairing["pairing_code"])
            return stranger[0], misses, locked[0]

    stranger, misses, locked = run(go())
    assert stranger == 404 and misses == [404] * mgr.CLAIM_FAILURES_MAX and locked == 429


def test_a_claim_by_the_short_code_pairs_and_the_host_sees_it_claimed(tmp_path):
    async def go():
        async with gate_at(tmp_path) as (_g, port, state, _c):
            host = Host(port)
            await host.enroll()
            pairing = await host.pair()
            short = pairing["manual_pairing_code"].replace("-", "").lower()
            claimed = await http(port, "POST", mgr.CLAIM_PATH, ALICE, {"code": short})
            seen = await host.call(
                "/pair/status", host.token, {"pairing_code": pairing["pairing_code"]}
            )
            listed = await http(port, "GET", mgr.HOSTS_PATH, ALICE)
            other = await http(port, "GET", mgr.HOSTS_PATH, BOB)
            return claimed, seen, listed, other, json.loads((state / mgr.HOSTS_FILE).read_text())

    claimed, seen, listed, other, stored = run(go())
    assert claimed[0] == 200 and seen == (200, {"claimed": True})
    assert listed[1]["hosts"][0]["paired"] is True and listed[1]["hosts"][0]["linked"] is False
    assert other[1] == {"hosts": []}
    assert stored["hosts"][0]["paired"] is True


def test_revoke_forgets_the_host_closes_its_link_and_ends_its_streams(tmp_path):
    async def go():
        async with gate_at(tmp_path) as (_g, port, _s, _c):
            host = await paired_host(port)
            controller = await Controller.attach(port)
            await controller.initialize()
            stranger = await http(port, "POST", mgr.REVOKE_PATH, BOB, {"server_id": host.server_id})
            revoked = await http(
                port, "POST", mgr.REVOKE_PATH, ALICE, {"server_id": host.server_id}
            )
            code = await controller.closed_with()
            await asyncio.wait_for(host.task, 5)
            again = await open_ws(port, mgr.SERVER_PATH, host.headers())
            return (
                stranger[0],
                revoked[0],
                code,
                host.closes,
                again[2][:12],
                await http(port, "GET", mgr.HOSTS_PATH, ALICE),
            )

    stranger, revoked, code, closes, again, listed = run(go())
    assert (stranger, revoked) == (404, 200)
    assert code == mgr.CLOSE_POLICY and closes == [mgr.CLOSE_POLICY]
    assert again == b"HTTP/1.1 401" and listed[1] == {"hosts": []}


# -- the controller side ---------------------------------------------------------------------------


def test_an_unpaired_host_is_not_a_placement_choice(tmp_path):
    async def go():
        async with gate_at(tmp_path) as (_g, port, _s, _c):
            host = Host(port)
            await host.enroll()
            await host.link()
            return (await Controller.attach(port)).head, host.received

    head, received = run(go())
    assert head.startswith(b"HTTP/1.1 502 ")  # the node's own path: no app-server socket here
    assert received == []


def test_a_controller_drives_a_paired_host_with_codexs_envelopes(tmp_path):
    async def go():
        async with gate_at(tmp_path) as (_g, port, _s, _c):
            host = await paired_host(port)
            controller = await Controller.attach(port)
            reply = await controller.initialize()
            await controller.send({"id": 7, "method": "thread/list", "params": {"limit": 3}})
            answer = await controller.recv()
            await until(lambda: len(host.of_type("ack")) >= 2)
            return controller.head, reply, answer, host

    head, reply, answer, host = run(go())
    assert head.startswith(b"HTTP/1.1 101 ") and b"Sec-WebSocket-Accept:" in head
    assert reply == {"id": 1, "result": HOST_RESULT}
    assert answer["id"] == 7 and answer["result"]["echo"] == {"limit": 3}
    first, second, third = host.of_type("client_message")
    assert (
        first["message"]["method"] == "initialize" and third["message"]["method"] == "thread/list"
    )
    assert second["message"] == {"method": "initialized"}
    assert [e["seq_id"] for e in (first, second, third)] == [0, 1, 2]
    assert len({(e["client_id"], e["stream_id"]) for e in (first, second, third)}) == 1
    assert all(isinstance(e["cursor"], str) for e in (first, second, third))
    acks = host.of_type("ack")
    assert [a["seq_id"] for a in acks] == [0, 1]  # one per server message, keyed to its seq_id


def test_no_bearer_or_server_token_reaches_the_host(tmp_path):
    async def go():
        async with gate_at(tmp_path) as (_g, port, _s, _c):
            host = await paired_host(port)
            controller = await Controller.attach(port)
            await controller.initialize()
            return json.dumps(host.received), ALICE, host.token

    seen, bearer, token = run(go())
    assert bearer not in seen and token not in seen


def test_a_request_before_initialize_is_answered_not_initialized_and_never_reaches_the_host(
    tmp_path,
):
    async def go():
        async with gate_at(tmp_path) as (_g, port, _s, _c):
            host = await paired_host(port)
            controller = await Controller.attach(port)
            await controller.send({"id": 3, "method": "thread/list"})
            await controller.send({"method": "initialized"})
            answer = await controller.recv()
            await asyncio.sleep(0.1)
            return answer, host.received

    answer, received = run(go())
    assert answer["id"] == 3 and answer["error"]["code"] == mgr.NOT_INITIALIZED
    assert received == []


def test_bad_json_and_non_text_frames_from_a_controller(tmp_path):
    async def go():
        async with gate_at(tmp_path) as (_g, port, _s, _c):
            host = await paired_host(port)
            controller = await Controller.attach(port)
            controller.writer.write(frame(TEXT, b"{not json", masked=True))
            await controller.writer.drain()
            first = await controller.recv()
            controller.writer.write(frame(TEXT, b"[1]", masked=True))
            await controller.writer.drain()
            second = await controller.recv()
            controller.writer.write(frame(BINARY, b"\x00", masked=True))
            await controller.writer.drain()
            return first, second, await controller.closed_with(), host.received

    first, second, code, received = run(go())
    assert (
        first["error"]["code"] == mgr.PARSE_ERROR and second["error"]["code"] == mgr.INVALID_REQUEST
    )
    assert code == mgr.CLOSE_UNSUPPORTED and received == []


def test_an_unmasked_frame_from_a_controller_closes_with_a_protocol_error(tmp_path):
    async def go():
        async with gate_at(tmp_path) as (_g, port, _s, _c):
            _host = await paired_host(port)
            controller = await Controller.attach(port)
            controller.writer.write(frame(TEXT, b"{}", masked=False))
            await controller.writer.drain()
            return await controller.closed_with()

    assert run(go()) == mgr.CLOSE_PROTOCOL


def test_a_large_message_goes_to_the_host_in_codexs_chunks_and_back(tmp_path):
    async def go():
        async with gate_at(tmp_path) as (_g, port, _s, _c):
            host = await paired_host(port)
            host.autoreply = False
            controller = await Controller.attach(port)
            await controller.send(INIT)
            await until(lambda: host.received)
            key = (host.received[0]["client_id"], host.received[0]["stream_id"])
            await host.say(key, {"id": 1, "result": HOST_RESULT})
            await controller.recv()
            await controller.send({"method": "initialized"})
            big = {"id": 9, "method": "x", "params": {"blob": "a" * 250_000}}
            await controller.send(big)
            await until(lambda: host.of_type("client_message_chunk"))
            await until(lambda: len(host.of_type("client_message_chunk")) >= 3)
            huge = {"id": 9, "result": {"blob": "b" * 400_000}}
            await host.say(key, huge, chunked=True)
            return big, await controller.recv(), huge, host

    big, got, huge, host = run(go())
    chunks = host.of_type("client_message_chunk")
    assert [c["segment_id"] for c in chunks] == list(range(len(chunks)))
    assert {c["segment_count"] for c in chunks} == {len(chunks)} and len(
        {c["seq_id"] for c in chunks}
    ) == 1
    assert all(len(c["message_chunk_base64"]) <= mgr.SEGMENT_MAX for c in chunks)
    raw = b"".join(base64.b64decode(c["message_chunk_base64"]) for c in chunks)
    assert len(raw) == chunks[0]["message_size_bytes"] and json.loads(raw) == big
    assert got == huge


@pytest.mark.parametrize(
    "damage",
    [
        {"message_chunk_base64": "!!not base64!!"},
        {"segment_id": 2},  # a gap: segment 1 never came
        {"message_size_bytes": 5},  # the size does not match what arrived
    ],
)
def test_a_damaged_chunk_ends_the_stream_and_the_host_is_told(tmp_path, damage):
    async def go():
        async with gate_at(tmp_path) as (_g, port, _s, _c):
            host = await paired_host(port)
            controller = await Controller.attach(port)
            await controller.initialize()
            key = (host.received[0]["client_id"], host.received[0]["stream_id"])
            raw = json.dumps({"id": 5, "result": {"blob": "z" * 120_000}}).encode()
            parts = mgr.chunks_of(raw)
            event = {
                "type": "server_message_chunk",
                "client_id": key[0],
                "stream_id": key[1],
                "seq_id": 50,
                "segment_id": 0,
                "segment_count": parts[0][1],
                "message_size_bytes": parts[0][2],
                "message_chunk_base64": parts[0][3],
            }
            await host.raw({**event, **damage})
            if "segment_id" in damage or "message_size_bytes" in damage:
                await host.raw(
                    {**event, "segment_id": 1, **damage}
                    if "segment_id" not in damage
                    else {**event, **damage}
                )
            return await controller.closed_with(), host

    code, host = run(go())
    assert code == mgr.CLOSE_PROTOCOL
    assert host.of_type("client_closed")


def test_a_replayed_server_envelope_is_acked_and_not_delivered_twice(tmp_path):
    async def go():
        async with gate_at(tmp_path) as (_g, port, _s, _c):
            host = await paired_host(port)
            controller = await Controller.attach(port)
            await controller.initialize()
            key = (host.received[0]["client_id"], host.received[0]["stream_id"])
            await host.say(key, {"method": "turn/started"}, seq=5)
            first = await controller.recv()
            await host.say(key, {"method": "turn/started"}, seq=5)  # the host resent it
            await host.say(key, {"method": "turn/completed"}, seq=6)
            second = await controller.recv()
            await until(lambda: [a["seq_id"] for a in host.of_type("ack")].count(5) == 2)
            return first, second

    first, second = run(go())
    assert first["method"] == "turn/started" and second["method"] == "turn/completed"


def test_envelopes_for_a_stream_the_host_does_not_own_go_nowhere(tmp_path):
    async def go():
        async with gate_at(tmp_path) as (_g, port, _s, _c):
            mine = await paired_host(port)
            theirs = await paired_host(port, bearer=BOB, installation="inst-b")
            controller = await Controller.attach(port)
            await controller.initialize()
            key = (mine.received[0]["client_id"], mine.received[0]["stream_id"])
            await theirs.say(key, {"method": "evil"}, seq=99)
            await mine.say(key, {"method": "fine"}, seq=99)
            return await controller.recv(), theirs.received

    got, other_received = run(go())
    assert got["method"] == "fine" and other_received == []


# -- reconnect ---------------------------------------------------------------------------------------


def test_a_controller_that_drops_and_returns_keeps_its_session(tmp_path):
    async def go():
        async with gate_at(tmp_path) as (_g, port, _s, _c):
            host = await paired_host(port)
            controller = await Controller.attach(port)
            await controller.initialize()
            first_key = (host.received[0]["client_id"], host.received[0]["stream_id"])
            controller.drop()  # no close frame: the connection just goes away
            await asyncio.sleep(0.05)
            await host.say(first_key, {"method": "turn/completed", "params": {"n": 1}})
            await host.say(first_key, {"method": "item/done", "params": {"n": 2}})
            again = await Controller.attach(port)
            queued = [await again.recv(), await again.recv()]
            await again.send({"id": 11, "method": "initialize", "params": {}})
            replay = await again.recv()
            await again.send({"method": "initialized"})
            await again.send({"id": 12, "method": "thread/list"})
            answer = await again.recv()
            return host, first_key, queued, replay, answer

    host, key, queued, replay, answer = run(go())
    assert [m["params"]["n"] for m in queued] == [1, 2]  # what came while it was away, in order
    assert replay == {"id": 11, "result": HOST_RESULT}  # answered by the primary, own id
    assert answer["id"] == 12 and answer["result"]["stream"] == key[1]
    assert [m.get("method") for m in host.messages()] == [
        "initialize",
        "initialized",
        "thread/list",
    ]
    assert len({(e["client_id"], e["stream_id"]) for e in host.of_type("client_message")}) == 1
    assert [e["seq_id"] for e in host.of_type("client_message")] == [0, 1, 2]


def test_a_clean_close_ends_the_stream_for_good(tmp_path):
    async def go():
        async with gate_at(tmp_path) as (_g, port, _s, _c):
            host = await paired_host(port)
            controller = await Controller.attach(port)
            await controller.initialize()
            controller.writer.write(frame(CLOSE, struct.pack("!H", 1000), masked=True))
            await controller.writer.drain()
            await until(lambda: host.of_type("client_closed"))
            again = await Controller.attach(port)
            await again.initialize()
            await until(lambda: len(host.of_type("client_message")) >= 4)
            return host

    host = run(go())
    closed = host.of_type("client_closed")[0]
    starts = [
        e for e in host.of_type("client_message") if e["message"].get("method") == "initialize"
    ]
    assert closed["stream_id"] == starts[0]["stream_id"]
    assert starts[0]["stream_id"] != starts[1]["stream_id"]  # a new stream, a fresh initialize


def test_a_stream_nobody_returns_to_is_closed_after_the_window(tmp_path):
    async def go():
        async with gate_at(tmp_path) as (gate, port, _s, _c):
            gate.relay.detach_window = 0.1
            host = await paired_host(port)
            controller = await Controller.attach(port)
            await controller.initialize()
            controller.drop()
            await until(lambda: host.of_type("client_closed"))
            again = await Controller.attach(port)
            await again.initialize()
            return host

    host = run(go())
    starts = [
        e for e in host.of_type("client_message") if e["message"].get("method") == "initialize"
    ]
    assert len(starts) == 2 and starts[0]["stream_id"] != starts[1]["stream_id"]


def test_what_piles_up_while_a_controller_is_away_is_bounded(tmp_path, monkeypatch):
    monkeypatch.setattr(mgr, "QUEUE_MESSAGES_MAX", 3)

    async def go():
        async with gate_at(tmp_path) as (_g, port, _s, _c):
            host = await paired_host(port)
            controller = await Controller.attach(port)
            await controller.initialize()
            key = (host.received[0]["client_id"], host.received[0]["stream_id"])
            controller.drop()
            await asyncio.sleep(0.05)
            for n in range(5):
                await host.say(key, {"method": "n", "params": n})
            await until(lambda: host.of_type("client_closed"))
            return host

    assert run(go()).of_type("client_closed")


def test_the_host_going_down_closes_controllers_and_a_return_is_refused_not_served_elsewhere(
    tmp_path,
):
    async def go():
        async with gate_at(tmp_path) as (_g, port, _s, _c):
            host = await paired_host(port)
            controller = await Controller.attach(port)
            await controller.initialize()
            await host.drop()
            code = await controller.closed_with()
            down = await Controller.attach(port)  # while the host is down
            refused = down.head + await asyncio.wait_for(down.reader.read(), 5)
            await host.link()  # the host comes back with the same token
            again = await Controller.attach(port)
            await again.send(INIT)
            replay = await again.recv()
            return code, refused, replay

    code, refused, replay = run(go())
    assert code == mgr.CLOSE_RETRY
    assert refused.startswith(b"HTTP/1.1 503 ") and b"host_unavailable" in refused
    assert replay == {"id": 1, "result": HOST_RESULT}  # the stream survived the host's reconnect


def test_a_cursor_replays_the_client_messages_the_host_did_not_see(tmp_path):
    async def go():
        async with gate_at(tmp_path) as (_g, port, _s, _c):
            host = await paired_host(port)
            controller = await Controller.attach(port)
            await controller.initialize()
            await controller.send({"id": 2, "method": "a"})
            await controller.recv()
            await controller.send({"id": 3, "method": "b"})
            await controller.recv()
            cursors = [e["cursor"] for e in host.of_type("client_message")]
            await host.drop()
            fresh = Host(port, installation=host.installation)
            fresh.server_id, fresh.token = host.server_id, host.token
            fresh.autoreply = False
            await fresh.link(cursor=cursors[1])
            await until(lambda: len(fresh.received) >= 2)
            await asyncio.sleep(0.05)
            nothing = Host(port, installation=host.installation)
            nothing.server_id, nothing.token, nothing.autoreply = host.server_id, host.token, False
            await nothing.link(cursor="not-a-number")
            await asyncio.sleep(0.1)
            return cursors, fresh.received, nothing.received

    _cursors, replayed, none = run(go())
    assert [e["message"]["method"] for e in replayed] == ["a", "b"]
    assert none == []  # a cursor that is not a number replays nothing


def test_a_second_link_for_one_host_replaces_the_first(tmp_path):
    async def go():
        async with gate_at(tmp_path) as (_g, port, _s, _c):
            first = await paired_host(port)
            second = Host(port, installation=first.installation)
            second.server_id, second.token = first.server_id, first.token
            await second.link()
            await asyncio.wait_for(first.task, 5)
            controller = await Controller.attach(port)
            await controller.initialize()
            return first.closes, len(second.of_type("client_message"))

    closes, seen = run(go())
    assert closes == [mgr.CLOSE_GOING_AWAY] and seen >= 1


@pytest.mark.parametrize(
    "bad",
    [b"not json", b"[]", b'{"type":"server_message"}', b'{"type":"mystery","client_id":"c"}'],
)
def test_a_malformed_envelope_from_the_host_ends_the_link(tmp_path, bad):
    async def go():
        async with gate_at(tmp_path) as (_g, port, _s, _c):
            host = await paired_host(port)
            host.writer.write(frame(TEXT, bad, masked=True))
            await host.writer.drain()
            await asyncio.wait_for(host.task, 5)
            return host.closes

    assert run(go()) == [mgr.CLOSE_PROTOCOL]


def test_a_silent_host_link_and_an_expired_token_both_end(tmp_path):
    async def go():
        async with gate_at(tmp_path) as (gate, port, _s, _c):
            gate.relay.host_idle = 0.1
            silent = await paired_host(port)
            await asyncio.wait_for(silent.task, 5)
            gate.relay.host_idle = 30
            host = Host(port, installation="inst-2")
            await host.enroll()
            await host.link()
            gate.relay.clock = lambda: time.time() + mgr.TOKEN_TTL_S + mgr.TOKEN_GRACE_S + 1
            await host.raw(
                {
                    "type": "pong",
                    "client_id": "c",
                    "stream_id": "s",
                    "seq_id": 0,
                    "status": "unknown",
                }
            )
            await asyncio.wait_for(host.task, 5)
            return silent.closes, host.closes

    silent, expired = run(go())
    assert silent == [mgr.CLOSE_GOING_AWAY] and expired == [mgr.CLOSE_POLICY]


def test_streams_per_account_and_host_are_capped(tmp_path):
    async def go():
        async with gate_at(tmp_path) as (_g, port, _s, _c):
            host = await paired_host(port)
            held = [await Controller.attach(port) for _ in range(mgr.STREAMS_PER_HOST_USER_MAX)]
            extra = await Controller.attach(port)
            return held[0].head, await extra.closed_with(), host.server_id

    head, code, _host = run(go())
    assert head.startswith(b"HTTP/1.1 101 ") and code == mgr.CLOSE_RETRY


def test_another_account_is_never_bridged_to_a_host_that_is_not_theirs(tmp_path):
    async def go():
        async with gate_at(tmp_path) as (_g, port, _s, _c):
            host = await paired_host(port)
            stranger = await Controller.attach(port, bearer=BOB)
            return stranger.head, host.received

    head, received = run(go())
    assert head.startswith(b"HTTP/1.1 502 ") and received == []


# -- T15: an unmodified Codex host through `ragon relay-forward`, a Ragon host direct --------------------


def test_t15_two_hosts_two_routes_and_a_controller_reconnect(tmp_path, monkeypatch):
    monkeypatch.setattr(ModelGateService, "is_loopback", classmethod(lambda cls, peer: False))

    async def go():
        async with gate_at(tmp_path, tls=True) as (_g, port, _s, ca):
            context = ssl.create_default_context(cafile=ca)
            forward = RelayForward(("127.0.0.1", port), ca, "localhost")
            local = await forward.start()
            try:
                # the unmodified host speaks plain http to 127.0.0.1 and knows nothing of TLS
                codex = await paired_host(
                    local, claim_at=(port, context), bearer=ALICE, installation="codex-host"
                )
                ragon = await paired_host(port, bearer=BOB, ctx=context, installation="ragon-host")
                via_codex = await Controller.attach(port, ALICE, context)
                via_ragon = await Controller.attach(port, BOB, context)
                replies = [await via_codex.initialize(), await via_ragon.initialize()]
                via_codex.drop()
                await asyncio.sleep(0.05)
                back = await Controller.attach(port, ALICE, context)
                await back.send({"id": 21, "method": "initialize", "params": {}})
                resumed = await back.recv()
                await back.send({"id": 22, "method": "thread/list"})
                answer = await back.recv()
                return codex, ragon, replies, resumed, answer
            finally:
                forward.stop()

    codex, ragon, replies, resumed, answer = run(go())
    assert replies == [{"id": 1, "result": HOST_RESULT}] * 2
    assert resumed == {"id": 21, "result": HOST_RESULT} and answer["id"] == 22
    assert [m.get("method") for m in codex.messages()] == [
        "initialize",
        "initialized",
        "thread/list",
    ]
    assert [m.get("method") for m in ragon.messages()] == ["initialize", "initialized"]


# -- relay-forward --------------------------------------------------------------------------------------


def test_relay_forward_never_trusts_a_certificate_the_pinned_ca_did_not_sign(tmp_path):
    async def go():
        async with gate_at(tmp_path, tls=True, name="a") as (_g, port, _s, _ca):
            other = ModelGateTls.ensure(tmp_path / "tls-other", ["localhost"])
            forward = RelayForward(("127.0.0.1", port), other / "ca.pem", "localhost")
            local = await forward.start()
            try:
                reader, writer = await asyncio.open_connection("127.0.0.1", local)
                writer.write(b"POST /x HTTP/1.1\r\nContent-Length: 0\r\n\r\n")
                await writer.drain()
                return await asyncio.wait_for(reader.read(), 5)
            finally:
                forward.stop()

    assert run(go()) == b""  # closed with nothing copied: no fallback to plain


def test_relay_forward_listens_on_loopback_only_and_refuses_other_peers(tmp_path):
    async def go():
        async with gate_at(tmp_path, tls=True) as (_g, port, _s, ca):
            forward = RelayForward(("127.0.0.1", port), ca, "localhost")
            await forward.start()
            try:
                bound = forward.server.sockets[0].getsockname()[0]
                return bound, RelayForward.is_loopback("10.0.0.5"), RelayForward.is_loopback("::1")
            finally:
                forward.stop()

    assert run(go()) == ("127.0.0.1", False, True)


# -- the codec and the envelope helpers ----------------------------------------------------------------


def test_the_websocket_accept_key_is_the_rfc_example():
    assert mgr.WsConn.accept_key(b"dGhlIHNhbXBsZSBub25jZQ==") == b"s3pPLMBiTxaQ9kYGzzhZRbK+xOo="
    assert mgr.WsConn.valid_key(b"dGhlIHNhbXBsZSBub25jZQ==")
    assert not mgr.WsConn.valid_key(b"short") and not mgr.WsConn.valid_key(None)


def test_chunks_are_codexs_size_and_rebuild_the_message():
    raw = os.urandom(250_000)
    parts = mgr.chunks_of(raw)
    assert len(parts) == 3 and {p[1] for p in parts} == {3} and {p[2] for p in parts} == {len(raw)}
    assert all(len(p[3]) <= mgr.SEGMENT_MAX for p in parts)
    assert b"".join(base64.b64decode(p[3]) for p in parts) == raw
    assert len(mgr.chunks_of(b"{}")) == 1


def test_the_module_is_staged_beside_the_gates_service():
    from dreamference.vllm_server import model_gate

    assert (
        model_gate.RELAY_SOURCE.name == "model_gate_relay.py" and model_gate.RELAY_SOURCE.exists()
    )


# -- red-team fixes (D1 D2 D10) -----------------------------------------------------------------


def fresh_relay(tmp_path):
    return mgr.Relay(str(tmp_path))


def enrolled(r, user="acct-1", inst="inst-1"):
    code, doc = r.enroll(user, {"name": "box", "installation_id": inst}, inst)
    assert code == 200
    return doc


def test_a_failed_save_on_re_enrolment_keeps_the_enrolled_host_and_its_token(tmp_path):
    r = fresh_relay(tmp_path)
    doc = enrolled(r)
    token = doc["remote_control_token"]
    r.save = lambda: False
    code, _ = r.enroll("acct-1", {"name": "box2", "installation_id": "inst-1"}, "inst-1")
    assert code == 503
    host = (r.load() or {}).get(doc["server_id"])
    assert host is not None and host.name == "box"
    assert r.host_of_token(token) is host


def test_a_failed_save_on_a_new_enrolment_leaves_no_host(tmp_path):
    r = fresh_relay(tmp_path)
    r.save = lambda: False
    code, _ = r.enroll("acct-1", {"name": "box", "installation_id": "inst-1"}, "inst-1")
    assert code == 503
    assert not (r.load() or {})


def test_a_failed_save_on_refresh_keeps_the_token_the_host_holds(tmp_path):
    r = fresh_relay(tmp_path)
    doc = enrolled(r)
    old = doc["remote_control_token"]
    r.save = lambda: False
    args = {"server_id": doc["server_id"], "installation_id": "inst-1"}
    assert r.refresh("acct-1", args, "inst-1")[0] == 503
    assert r.host_of_token(old) is not None
    del r.save
    code, fresh = r.refresh("acct-1", args, "inst-1")
    assert code == 200 and r.host_of_token(old) is None
    assert r.host_of_token(fresh["remote_control_token"]) is not None


def test_deeply_nested_json_from_a_host_or_client_is_refused_not_raised():
    for deep in (b"[" * 5000, b"[" * 100_000):
        assert mgr.Relay.parse_envelope(deep) is None
        assert mgr.Relay.body_of(deep) is None


# -- isolated branch tests (cross-family review of the red-team fixes) ---------------------------


class Recorder:
    """Stands in for the relay's I/O methods so one branch runs alone."""

    def __init__(self, relay):
        self.ended, self.delivered, self.forwarded, self.acked = [], [], [], []

        async def end_stream(link, stream, code):
            self.ended.append(code)

        async def deliver(link, stream, text):
            self.delivered.append(text)

        async def to_host(link, stream, message):
            self.forwarded.append(message)

        async def ack(link, stream, seq, segment):
            self.acked.append(seq)

        relay.end_stream, relay.deliver, relay.to_host, relay.ack = (
            end_stream,
            deliver,
            to_host,
            ack,
        )


def new_stream():
    return mgr.Stream("acct-1", "client-1", "stream-1")


def chunk_envelope(raw, seq=0, segment=0, count=1, part=None):
    return {
        "type": mgr.KIND_CHUNK,
        "client_id": "client-1",
        "stream_id": "stream-1",
        "seq_id": seq,
        "segment_id": segment,
        "segment_count": count,
        "message_size_bytes": len(raw),
        "message_chunk_base64": base64.b64encode(raw).decode() if part is None else part,
    }


@pytest.mark.parametrize(
    "raw",
    [b"{not json", b"[" * 100_000, b'"unterminated'],
)
def test_a_reassembly_that_is_not_json_ends_the_stream_and_delivers_nothing(tmp_path, raw):
    r = fresh_relay(tmp_path)
    rec = Recorder(r)
    stream = new_stream()
    asyncio.run(r.take(None, stream, chunk_envelope(raw)))
    assert rec.ended == [mgr.CLOSE_PROTOCOL]
    assert rec.delivered == [] and rec.acked == [] and stream.seen_seq == -1


def test_a_chunk_of_the_wrong_size_or_bad_base64_ends_the_stream(tmp_path):
    r = fresh_relay(tmp_path)
    rec = Recorder(r)
    short = chunk_envelope(b'{"a":1}')
    short["message_size_bytes"] = 99
    asyncio.run(r.take(None, new_stream(), short))
    asyncio.run(r.take(None, new_stream(), chunk_envelope(b"x", part="@@@@")))
    assert rec.ended == [mgr.CLOSE_PROTOCOL] * 2 and rec.delivered == []


def test_a_whole_chunked_message_is_delivered_and_acked(tmp_path):
    r = fresh_relay(tmp_path)
    rec = Recorder(r)
    stream = new_stream()
    asyncio.run(r.take(None, stream, chunk_envelope(b'{"id": 1}')))
    assert rec.ended == [] and rec.delivered == ['{"id":1}'] and rec.acked == [0]


@pytest.mark.parametrize("text", ["{oops", "[" * 100_000, ""])
def test_a_controller_parse_failure_is_a_parse_error_and_is_not_forwarded(tmp_path, text):
    r = fresh_relay(tmp_path)
    rec = Recorder(r)
    asyncio.run(r.from_controller(None, new_stream(), text))
    assert rec.forwarded == []
    assert len(rec.delivered) == 1
    answer = json.loads(rec.delivered[0])
    assert answer["id"] is None and answer["error"]["code"] == mgr.PARSE_ERROR


def test_a_controller_message_that_is_not_an_object_is_invalid_and_not_forwarded(tmp_path):
    r = fresh_relay(tmp_path)
    rec = Recorder(r)
    asyncio.run(r.from_controller(None, new_stream(), "[1]"))
    assert rec.forwarded == []
    assert json.loads(rec.delivered[0])["error"]["code"] == mgr.INVALID_REQUEST


def test_the_initialize_reader_keeps_only_the_hosts_answer_to_the_initialize_id():
    stream = new_stream()
    stream.init_id = 7
    for text in ("{broken", "[" * 100_000, "[1]", '{"id":8,"result":{}}', '{"id":7,"error":{}}'):
        mgr.Relay.learn_initialize(stream, text)
        assert not stream.initialized
    mgr.Relay.learn_initialize(stream, '{"id":7,"result":{"ok":true}}')
    assert stream.initialized and stream.init_result == {"ok": True}
    mgr.Relay.learn_initialize(stream, '{"id":7,"result":{"ok":false}}')
    assert stream.init_result == {"ok": True}  # the first answer is kept


def test_a_controller_initialize_records_its_id_before_going_to_the_host(tmp_path):
    r = fresh_relay(tmp_path)
    rec = Recorder(r)
    stream = new_stream()

    async def not_here(link, stream, message):
        return False

    r.answered_here = not_here
    asyncio.run(r.from_controller(None, stream, '{"id":5,"method":"initialize"}'))
    assert stream.init_id == 5 and len(rec.forwarded) == 1
