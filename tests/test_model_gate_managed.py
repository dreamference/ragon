"""An account's managed settings follow the account through the gate to one shared app-server.

The gate's own check of the credential runs; only the accounts service behind it is a stand-in, and so
is the app-server, except in the last test. That one needs `RAGON_MANAGED_CONFIG_TEST_BIN`, a built
`ragon`.
"""

import asyncio
import json
import os
import shutil
import signal
import subprocess
import tempfile
import threading
from http.server import BaseHTTPRequestHandler, ThreadingHTTPServer
from pathlib import Path

import pytest
from test_model_gate_router import SimNode, make, thread
from test_model_gate_session_ws import (
    BINARY,
    CLOSE,
    PING,
    PONG,
    TEXT,
    AppServer,
    body,
    exchange,
    frame,
    read_frame,
    status,
    upgrade,
    with_gate,
)

from dreamference.vllm_server import model_gate
from dreamference.vllm_server.model_gate_auth import ModelGateAuth
from dreamference.vllm_server.model_gate_managed import BUNDLE_DIR, BUNDLE_LIMIT, ManagedConfig
from dreamference.vllm_server.model_gate_service import ModelGateService

ALICE, BOB = "a" * 32, "b" * 32
KEYS = {"sk-ragon-alice": ("alice", ALICE), "sk-ragon-bob": ("bob", BOB)}
SETTINGS = 'model_reasoning_effort = "low"\n[features]\nweb_search = true\n'
FLAT = {"model_reasoning_effort": "low", "features.web_search": True}


@pytest.fixture(autouse=True)
def accounts(monkeypatch):
    async def lookup(self, bearer):
        name, sub = KEYS.get(bearer, (None, None))
        return {"name": name, "sub": sub, "claims": None} if name else None

    lines: list[str] = []
    monkeypatch.setattr(ModelGateAuth, "lookup", lookup)
    monkeypatch.setattr(ModelGateService, "log", classmethod(lambda cls, line: lines.append(line)))
    return lines


def staged(tmp_path, monkeypatch, enabled=True, text: str | None = SETTINGS):
    """The gate's state as the primary stages it from its own configuration."""
    state, home = tmp_path / "state", tmp_path / "codex-home"
    (state / BUNDLE_DIR).mkdir(parents=True, exist_ok=True)
    home.mkdir(exist_ok=True)
    (home / "config.toml").write_text(f"[features]\nremote_sessions = {json.dumps(enabled)}\n")
    monkeypatch.setenv("CODEX_HOME", str(home))
    monkeypatch.setattr(model_gate, "GATE_DIR", state)
    model_gate.ModelGate.write_remote_session_features()
    if text is not None:
        (state / BUNDLE_DIR / f"{ALICE}.toml").write_text(text)


async def session(port, who, *frames, extra=b""):
    """Attaches as `who`, sends the frames and gives back what came for each of them."""
    reader, writer = await asyncio.open_connection("127.0.0.1", port)
    writer.write(upgrade(token=f"sk-ragon-{who}", extra=extra))
    head = await reader.readuntil(b"\r\n\r\n")
    assert status(head) == 101
    answers = []
    for sent in frames:
        writer.write(sent)
        answers.append(await read_frame(reader))
    writer.close()
    return answers


def request(method, params=None, **more):
    message = {"id": 1, "method": method, **({} if params is None else {"params": params}), **more}
    return frame(TEXT, json.dumps(message).encode(), masked=True)


def test_two_accounts_on_one_app_server_get_their_own_settings(tmp_path, monkeypatch):
    staged(tmp_path, monkeypatch)
    calls = [
        request("thread/start", {"cwd": "/w"}),
        request("thread/resume", {"threadId": "t"}),
        request("thread/fork", {"threadId": "t"}),
        request("thread/start"),
        request("turn/start", {"threadId": "t", "config": {}}),
    ]

    async def body_(port, app):
        managed = await session(port, "alice", *calls)
        unmanaged = await session(port, "bob", *calls)
        return [json.loads(data) for _, data in managed], [json.loads(d) for _, d in unmanaged]

    managed, unmanaged = asyncio.run(with_gate(tmp_path, body_))
    assert [call["params"].get("config") for call in managed] == [FLAT, FLAT, FLAT, FLAT, {}]
    assert managed[0]["params"]["cwd"] == "/w" and managed[1]["params"]["threadId"] == "t"
    assert unmanaged[0]["params"] == {"cwd": "/w"} and "params" not in unmanaged[3]


def test_the_switch_and_the_file_count_from_the_next_attach(tmp_path, monkeypatch):
    start = request("thread/start", {})

    async def body_(port, app):
        seen = []
        for enabled, text in ((True, SETTINGS), (False, None), (True, 'model = "m"')):
            staged(tmp_path, monkeypatch, enabled, text)
            ((_, data),) = await session(port, "alice", start)
            seen.append(json.loads(data)["params"].get("config"))
        return seen

    assert asyncio.run(with_gate(tmp_path, body_)) == [FLAT, None, {"model": "m"}]


def test_other_frames_of_a_managed_session_pass_as_they_are(tmp_path, monkeypatch):
    staged(tmp_path, monkeypatch)
    odd = b'{ "id":1,  "method":"turn/start","params":{"text":"\xc3\xa9"} }'
    whole = json.dumps({"id": 2, "method": "thread/start", "params": {}}).encode()
    first = bytearray(frame(TEXT, whole[:20], masked=True))
    first[0] &= 0x7F  # not the last part
    parts = bytes(first) + frame(PING, b"mid", masked=True) + frame(0, whole[20:], masked=True)

    async def body_(port, app):
        return await session(
            port,
            "alice",
            frame(TEXT, odd, masked=True),
            frame(TEXT, b"not json", masked=True),
            frame(TEXT, b"[1]", masked=True),
            frame(BINARY, b"\x00\xff", masked=True),
            frame(PING, b"p", masked=True),
            parts,
            b"",
            frame(CLOSE, b"\x03\xe8", masked=True),
            extra=b"Sec-WebSocket-Extensions: permessage-deflate\r\n",
        ), app

    answers, app = asyncio.run(with_gate(tmp_path, body_))
    assert answers[:6] == [
        (TEXT, odd),
        (TEXT, b"not json"),
        (TEXT, b"[1]"),
        (BINARY, b"\x00\xff"),
        (PONG, b"p"),
        (PONG, b"mid"),
    ]
    assert json.loads(answers[6][1])["params"] == {"config": FLAT}
    assert answers[7] == (CLOSE, b"\x03\xe8"), "the app-server's answer to a close still comes"
    assert b"permessage-deflate" not in app.heads[0]


@pytest.mark.parametrize("text", ["model = ", "x = 1979-05-27", "a = 'b'\n" + "#" * BUNDLE_LIMIT])
def test_settings_that_cannot_be_used_refuse_the_attach(tmp_path, monkeypatch, accounts, text):
    staged(tmp_path, monkeypatch, text=text)

    async def body_(port, app):
        refused = await exchange(port, upgrade(token="sk-ragon-alice"))
        await session(port, "bob", request("thread/start", {}))
        return refused, app.frames

    refused, frames = asyncio.run(with_gate(tmp_path, body_))
    assert status(refused) == 500 and b"managed_config_unavailable" in body(refused)
    assert len(frames) == 1
    assert "session refused (managed configuration) user=alice" in accounts


@pytest.mark.parametrize(
    ("given", "expected"),
    [
        (None, {"a.b": 1, "a.c.d": 2, "e": 3}),
        ({"e": 9}, {"a.b": 1, "a.c.d": 2, "e": 9}),
        ({"a.b": 9, "z": 0}, {"a.b": 9, "z": 0, "a.c.d": 2, "e": 3}),
        ({"a.b.x": 9}, {"a.b.x": 9, "a.c.d": 2, "e": 3}),
        ({"a": {"b": 9}}, {"a": {"b": 9, "c": {"d": 2}}, "e": 3}),
        ({"a": {"c": 9}}, {"a": {"b": 1, "c": 9}, "e": 3}),
        ({"a.c": {"x": 9}}, {"a.b": 1, "a.c": {"x": 9, "d": 2}, "e": 3}),
        ({"a": 9}, {"a": 9, "e": 3}),
    ],
)
def test_a_setting_the_client_sends_itself_stays(given, expected):
    settings = {"a": {"b": 1, "c": {"d": 2}}, "e": 3}
    params = {} if given is None else {"config": given}
    before = json.dumps(params)
    assert ManagedConfig.add("thread/start", params, settings) == {"config": expected}
    assert json.dumps(params) == before


def test_a_table_with_a_dot_in_a_key_is_given_whole():
    settings = {"projects": {"/w/a.b": {"trust_level": "trusted"}}, "x": {}}
    assert dict(ManagedConfig.leaves(settings)) == settings


def test_an_account_id_never_names_another_file(tmp_path):
    (tmp_path / BUNDLE_DIR).mkdir()
    (tmp_path / "x.toml").write_text("a = 1")
    for account in (None, "", "../x", ALICE.upper(), f"{ALICE}\n"):
        assert ManagedConfig.contents(str(tmp_path), account) is None


def test_the_router_adds_the_settings_also_when_it_resumes_a_thread_itself():
    async def scenario():
        nodes, rig = make({"A": SimNode("A", [thread("a1", 10)])})
        rig.router.settings.managed = lambda method, params: ManagedConfig.add(
            method, params, {"e": 3}
        )
        async with rig:
            await rig.start()
            await rig.driver.call("thread/start", {})
            await rig.driver.call("thread/resume", {"threadId": "a1"})
            await rig.driver.call("thread/read", {"threadId": "a1"})
            held = await rig.router.upstream("A")
            await rig.router.resume_thread(held, "a1")
        return [
            (message["method"], message["params"].get("config"))
            for message in nodes["A"].received
            if message["method"].startswith("thread/")
        ]

    assert asyncio.run(scenario()) == [
        ("thread/start", {"e": 3}),
        ("thread/resume", {"e": 3}),
        ("thread/read", None),
        ("thread/resume", {"e": 3}),
    ]


def test_the_primary_with_a_router_gives_an_account_its_settings(tmp_path, monkeypatch):
    staged(tmp_path, monkeypatch)
    (tmp_path / "state" / "placement.json").write_text(
        json.dumps({"role": "primary", "node_id": "main", "router": True})
    )

    async def converse(self, reader, writer):
        while True:
            _, payload = await read_frame(reader)
            message = json.loads(payload)
            self.frames.append(message)
            if "id" in message:
                result = {"codexHome": "/x", "thread": {"id": "t"}, "config": message["params"]}
                answer = json.dumps({"id": message["id"], "result": result}).encode()
                writer.write(frame(TEXT, answer, masked=False))
                await writer.drain()

    monkeypatch.setattr(AppServer, "converse", converse)
    hello = request("initialize", {"clientInfo": {"name": "t", "version": "1"}})
    start = frame(TEXT, b'{"id":2,"method":"thread/start","params":{}}', masked=True)

    async def body_(port, app):
        answers = []
        for who in ("alice", "bob"):
            _, (_, answer) = await session(port, who, hello, start)
            answers.append(json.loads(answer)["result"]["config"])
        return answers

    managed, unmanaged = asyncio.run(with_gate(tmp_path, body_))
    assert managed == {"config": FLAT}
    assert unmanaged == {}


@pytest.mark.skipif("RAGON_MANAGED_CONFIG_TEST_BIN" not in os.environ, reason="needs a built ragon")
def test_a_real_app_server_applies_them_to_the_managed_account_only(tmp_path, monkeypatch):
    """One signed-out app-server, two accounts, restarted sessions and the switch turned off."""
    binary = Path(os.environ["RAGON_MANAGED_CONFIG_TEST_BIN"]).resolve(strict=True)
    folder = Path(tempfile.mkdtemp(prefix="mc", dir="/tmp"))
    sock, home = folder / "app.sock", folder / "home"
    (home / ".ragon").mkdir(parents=True)

    class Models(BaseHTTPRequestHandler):
        def log_message(self, *args):
            return

        def do_GET(self):
            answer = b'{"object":"list","data":[{"id":"fixture","max_model_len":32768}]}'
            self.send_response(200)
            self.send_header("Content-Type", "application/json")
            self.send_header("Content-Length", str(len(answer)))
            self.end_headers()
            self.wfile.write(answer)

    engine = ThreadingHTTPServer(("127.0.0.1", 0), Models)
    threading.Thread(target=engine.serve_forever, daemon=True).start()
    env = {
        "DREAMFERENCE_VLLM_HOST": f"http://127.0.0.1:{engine.server_port}",
        "PATH": os.environ["PATH"],
        "HOME": str(home),
        "CODEX_HOME": str(home / ".ragon"),
        "XDG_RUNTIME_DIR": str(folder),
    }
    server = subprocess.Popen(
        [binary, "app-server", "--listen", f"unix://{sock}"],
        env=env,
        cwd=home,
        stdin=subprocess.DEVNULL,
        stdout=subprocess.DEVNULL,
        stderr=subprocess.DEVNULL,
        start_new_session=True,
    )

    async def effort(port, who):
        reader, writer = await asyncio.open_connection("127.0.0.1", port)
        writer.write(upgrade(token=f"sk-ragon-{who}"))
        assert status(await reader.readuntil(b"\r\n\r\n")) == 101
        info = {"clientInfo": {"name": "t", "version": "1"}}
        writer.write(request("initialize", info))
        writer.write(frame(TEXT, b'{"method":"initialized"}', masked=True))
        start = {"id": 2, "method": "thread/start", "params": {"ephemeral": True}}
        writer.write(frame(TEXT, json.dumps(start).encode(), masked=True))
        while True:
            message = json.loads((await read_frame(reader))[1])
            if message.get("id") == 2 and "method" not in message:
                writer.close()
                return message["result"]["reasoningEffort"]

    async def body_(port, app):
        while not sock.exists():
            await asyncio.sleep(0.1)
        seen = [await effort(port, "alice"), await effort(port, "bob")]
        staged(tmp_path, monkeypatch, text='model_reasoning_effort = "high"')
        seen.append(await effort(port, "alice"))
        staged(tmp_path, monkeypatch, enabled=False)
        seen.append(await effort(port, "alice"))
        return seen

    staged(tmp_path, monkeypatch)
    try:
        first, other, changed, off = asyncio.run(with_gate(tmp_path, body_, app_socket=str(sock)))
    finally:
        os.killpg(server.pid, signal.SIGKILL)
        server.wait()
        engine.shutdown()
        engine.server_close()
        shutil.rmtree(folder, ignore_errors=True)
    assert (first, changed) == ("low", "high")
    assert other == off and other not in ("low", "high")
