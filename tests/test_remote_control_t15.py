"""T15: remote control through the primary end to end (specs/DREAMFERENCE_RAGON_REMOTE_SESSIONS.md §7.4).

The real gate (`ModelGateService` over TLS with test certificates) in front of the real accounts
service (password-grant bearers, `/oauth/userinfo`, `/ragon/v1/users/me`, the watch audit routes
writing the Admin audit file). A host speaks Codex's `remote_control/` protocol to the gate: it
enrols over HTTPS with its owner's bearer, opens the `/server` socket with Codex's headers and
answers envelopes. Behind the host sits a small app-server with the Codex rules T15 relies on:

- a thread stays loaded while a turn is active, also with no subscriber left
  (`thread_lifecycle.rs`: unloading needs no subscriber AND an inactive thread);
- a pending approval outlives the connection it was sent to (`outgoing_message.rs`
  `connection_closed` drops only that connection's request contexts) and `thread/resume` sends it
  again (F13).

The host reaches the gate three ways: directly over TLS (a Ragon host), through a loopback byte
forwarder that does what `ragon relay-forward` does (an unmodified Codex host's
`chatgpt_base_url = http://127.0.0.1:<port>/backend-api/`), and through the `ragon relay-forward`
binary itself when `RAGON_BIN` names one. The scripted host checks the wire, not Codex's binary:
the real-binary proof is the box run on two nodes. No model, no network beyond loopback.
"""

import asyncio
import base64
import contextlib
import importlib.util
import json
import os
import ssl
import subprocess
import threading
import time
from datetime import UTC, datetime
from pathlib import Path

import pytest
import yaml
from remote_conform import MockModel, environment
from test_model_gate_session_ws import AppServer

from dreamference.accounts import AccountsService, AccountsStore
from dreamference.accounts.accounts_control_watch import AccountsControlWatch
from dreamference.audit.admin_audit import AdminAudit
from dreamference.vllm_server import model_gate_router as router
from dreamference.vllm_server.model_gate_service import ModelGateService
from dreamference.vllm_server.model_gate_tls import ModelGateTls

PREFIX = "/backend-api/wham/remote/control/server"
CLIENT_ID = "app_EMoamEEZ73f0CkXaXp7hrann"
APPROVAL = "item/commandExecution/requestApproval"


# -- the host: Codex's relay side and a small app-server behind it -------------------------------


class CodexHost:
    """One host: enrols, links its `/server` socket and serves each controller stream."""

    def __init__(self, dial, host_header):
        self.dial = dial  # async () -> (reader, writer) to the gate, as this host reaches it
        self.host_header = host_header
        self.seq: dict[tuple, int] = {}
        self.threads: dict[str, dict] = {}
        self.seen: list[tuple[tuple, dict]] = []
        self.closed = asyncio.Queue()
        self.next_request = 0
        self.enrolled: dict = {}
        self.task = None

    async def http(self, method, path, bearer, body=b""):
        reader, writer = await self.dial()
        writer.write(
            (
                f"{method} {path} HTTP/1.1\r\nHost: {self.host_header}\r\n"
                f"Authorization: Bearer {bearer}\r\nx-codex-installation-id: inst-t15\r\n"
                f"Content-Type: application/json\r\nContent-Length: {len(body)}\r\n\r\n"
            ).encode()
            + body
        )
        await writer.drain()
        raw = await asyncio.wait_for(reader.read(), 5)
        writer.close()
        return int(raw.split(b" ")[1]), json.loads(raw.partition(b"\r\n\r\n")[2] or b"null")

    async def enrol(self, bearer):
        body = {
            "name": "laptop",
            "os": "linux",
            "arch": "x86_64",
            "app_server_version": "0.0.0",
            "installation_id": "inst-t15",
        }
        status, self.enrolled = await self.http(
            "POST", PREFIX + "/enroll", bearer, json.dumps(body).encode()
        )
        assert status == 200, self.enrolled
        return self.enrolled["server_id"]

    async def upgrade(self):
        reader, writer = await self.dial()
        name = base64.b64encode(b"laptop").decode()
        writer.write(
            (
                f"GET {PREFIX} HTTP/1.1\r\nHost: {self.host_header}\r\nUpgrade: websocket\r\n"
                "Connection: Upgrade\r\nSec-WebSocket-Version: 13\r\n"
                "Sec-WebSocket-Key: dGhlIHNhbXBsZSBub25jZQ==\r\n"
                f"Authorization: Bearer {self.enrolled['remote_control_token']}\r\n"
                f"x-codex-server-id: {self.enrolled['server_id']}\r\nx-codex-name: {name}\r\n"
                "x-codex-protocol-version: 3\r\nx-codex-installation-id: inst-t15\r\n\r\n"
            ).encode()
        )
        head = await asyncio.wait_for(reader.readuntil(b"\r\n\r\n"), 5)
        return int(head.split(b" ")[1]), reader, writer

    async def link(self):
        status, reader, writer = await self.upgrade()
        assert status == 101
        self.socket = router.WsLink(reader, writer, server_side=False)
        self.task = asyncio.create_task(self.serve())

    async def serve(self):
        while (envelope := await self.socket.recv()) is not None:
            key = (envelope.get("client_id"), envelope.get("stream_id"))
            kind = envelope.get("type")
            if kind == "client_message":
                self.seen.append((key, envelope["message"]))
                await self.handle(key, envelope["message"])
            elif kind == "client_closed":
                for thread in self.threads.values():
                    thread["subs"].discard(key)
                self.closed.put_nowait(key)
            elif kind == "ping":
                status = "active" if key in self.seq else "unknown"
                await self.socket.send(
                    {"type": "pong", "status": status, "seq_id": self.seq.get(key, 0)}
                    | dict(zip(("client_id", "stream_id"), key, strict=True))
                )

    async def send(self, key, message):
        self.seq[key] = self.seq.get(key, 0) + 1
        envelope = {"type": "server_message", "message": message, "seq_id": self.seq[key]}
        await self.socket.send(envelope | dict(zip(("client_id", "stream_id"), key, strict=True)))

    async def tell(self, thread, message):
        for key in sorted(thread["subs"]):
            await self.send(key, message)

    async def handle(self, key, message):
        self.seq.setdefault(key, 0)
        method, ident, params = message.get("method"), message.get("id"), message.get("params")
        params = params if isinstance(params, dict) else {}
        thread = self.threads.get(params.get("threadId", ""))
        if method is None:  # a controller's answer to a server request
            await self.resolve(ident)
            return
        if method == "initialize":
            await self.send(key, {"id": ident, "result": {"userAgent": "codex-host/0.0.0"}})
        elif method == "thread/start":
            thread_id = f"th-{len(self.threads) + 1}"
            self.threads[thread_id] = {"id": thread_id, "turn": None, "pending": {}, "subs": {key}}
            await self.send(
                key, {"id": ident, "result": {"thread": {"id": thread_id, "turns": []}}}
            )
        elif method == "turn/start" and thread is not None:
            thread["turn"] = {"id": "tu-1", "status": "inProgress"}
            await self.send(key, {"id": ident, "result": {"turn": thread["turn"]}})
            note = {"threadId": thread["id"], "turn": thread["turn"]}
            await self.tell(thread, {"method": "turn/started", "params": note})
            self.next_request += 1
            ask = {
                "id": self.next_request,
                "method": APPROVAL,
                "params": {"threadId": thread["id"], "turnId": "tu-1", "itemId": "it-1"},
            }
            thread["pending"][self.next_request] = ask
            await self.tell(thread, ask)
        elif method == "thread/resume" and thread is not None:
            thread["subs"].add(key)
            turns = [thread["turn"]] if thread["turn"] else []
            await self.send(
                key, {"id": ident, "result": {"thread": {"id": thread["id"], "turns": turns}}}
            )
            for ask in thread["pending"].values():
                await self.send(key, ask)
        elif ident is not None:
            error = {"code": -32600, "message": f"{method}: thread not found"}
            await self.send(key, {"id": ident, "error": error})

    async def resolve(self, ident):
        for thread in self.threads.values():
            if thread["pending"].pop(ident, None) is not None:
                params = {"threadId": thread["id"], "requestId": ident}
                await self.tell(thread, {"method": "serverRequest/resolved", "params": params})
                thread["turn"] = {"id": "tu-1", "status": "completed"}
                note = {"threadId": thread["id"], "turn": thread["turn"]}
                await self.tell(thread, {"method": "turn/completed", "params": note})

    async def stop(self):
        if self.task is not None:
            self.task.cancel()
            await asyncio.gather(self.task, return_exceptions=True)


# -- the primary: accounts service, gate, three accounts -----------------------------------------


class Primary:
    """The real accounts service on a thread and the real gate over TLS in this process."""

    def __init__(self, tmp_path):
        self.tmp = tmp_path
        store = AccountsStore(
            tmp_path / "accounts.db", primary_name="box", audit_sink=lambda _l: None
        )
        self.ids = {
            "admin": store.create_user("t-admin", "admin-pass-1")["user_id"],
            "owner": store.create_user("t-owner", "owner-pass-2")["user_id"],
            "other": store.create_user("t-other", "other-pass-3")["user_id"],
        }
        oauth = AccountsService.build(store, tmp_path / "key.pem")
        self.audit_file = tmp_path / "audit.jsonl"
        audit = AdminAudit(path=self.audit_file, journal=lambda _line: None)
        oauth.control_watch = AccountsControlWatch(oauth, audit=audit)
        oauth.routes.update(oauth.control_watch.routes())
        self.tokens = {}
        self.owner_token_set = {}
        for who, password in (
            ("admin", "admin-pass-1"),
            ("owner", "owner-pass-2"),
            ("other", "other-pass-3"),
        ):
            form = f"grant_type=password&username=t-{who}&password={password}&client_id={CLIENT_ID}"
            status, _, tokens = oauth.handle(
                "POST",
                "/oauth/token",
                {"content-type": "application/x-www-form-urlencoded"},
                form.encode(),
            )
            assert status == 200
            self.tokens[who] = tokens["access_token"]
            if who == "owner":
                self.owner_token_set = tokens
        self.httpd = AccountsService.server(oauth, port=0)
        threading.Thread(target=self.httpd.serve_forever, daemon=True).start()

    async def start(self, model_port=9):
        folder = ModelGateTls.ensure(self.tmp / "tls", ["localhost"])
        gate_dir = self.tmp / "gate"
        gate_dir.mkdir()
        assert ModelGateTls.stage(folder, gate_dir)
        self.ca = str(folder / "ca.pem")
        state = self.tmp / "state"
        state.mkdir()
        self.app = AppServer(self.tmp / "app.sock")
        await self.app.start()
        self.gate = ModelGateService(
            ("127.0.0.1", 0),
            ("127.0.0.1", model_port),
            str(state),
            accounts=("127.0.0.1", self.httpd.server_address[1]),
            tls_dir=str(gate_dir / "tls"),
            app_server_socket=str(self.tmp / "app.sock"),
        )
        self.port = await self.gate.start()
        return self

    async def tls(self):
        context = ssl.create_default_context(cafile=self.ca)
        return await asyncio.open_connection(
            "127.0.0.1", self.port, ssl=context, server_hostname="localhost"
        )

    async def attach(self, who, watch=None):
        reader, writer = await self.tls()
        extra = f"Ragon-Watch: {watch}\r\n" if watch else ""
        writer.write(
            (
                f"GET / HTTP/1.1\r\nHost: localhost:{self.port}\r\nUpgrade: websocket\r\n"
                "Connection: Upgrade\r\nSec-WebSocket-Version: 13\r\n"
                "Sec-WebSocket-Key: dGhlIHNhbXBsZSBub25jZQ==\r\n"
                f"Authorization: Bearer {self.tokens[who]}\r\n{extra}\r\n"
            ).encode()
        )
        head = await asyncio.wait_for(reader.readuntil(b"\r\n\r\n"), 5)
        status = int(head.split(b" ")[1])
        if status != 101:
            writer.close()
            return status, None
        return status, Controller(router.WsLink(reader, writer, server_side=False), writer)

    def audit(self):
        if not self.audit_file.exists():
            return []
        return [json.loads(line) for line in self.audit_file.read_text().splitlines()]

    async def stop(self):
        self.gate.server.close()
        if self.gate.control.task is not None:
            self.gate.control.task.cancel()
        await self.app.stop()
        self.httpd.shutdown()
        self.httpd.server_close()


class Controller:
    """A front-door client: requests by id, everything else kept in arrival order."""

    def __init__(self, link, writer):
        self.link = link
        self.writer = writer
        self.inbox: list[dict] = []
        self.next_id = 0

    async def until(self, wanted):
        for index, message in enumerate(self.inbox):
            if wanted(message):
                return self.inbox.pop(index)
        while True:
            message = await asyncio.wait_for(self.link.recv(), 5)
            assert message is not None, "the gate closed the controller's socket"
            if wanted(message):
                return message
            self.inbox.append(message)

    async def call(self, method, params=None):
        self.next_id += 1
        ident = self.next_id
        await self.link.send({"id": ident, "method": method, "params": params or {}})
        return await self.until(lambda m: m.get("id") == ident and "method" not in m)

    def method(self, name):
        return lambda m: m.get("method") == name


def run(body, tmp_path, *, host_via="direct"):
    async def main():
        primary = await Primary(tmp_path).start()
        forwarder = None
        if host_via == "direct":
            host = CodexHost(primary.tls, f"localhost:{primary.port}")
        else:
            forwarder = await (
                stand_in_forwarder(primary)
                if host_via == "forwarder"
                else binary_forwarder(primary, tmp_path)
            )
            port = forwarder[0]
            host = CodexHost(
                lambda: asyncio.open_connection("127.0.0.1", port), f"127.0.0.1:{port}"
            )
        try:
            server_id = await host.enrol(primary.tokens["owner"])
            await host.link()
            await body(primary, host, server_id)
        finally:
            await host.stop()
            if forwarder is not None:
                await forwarder[1]()
            await primary.stop()

    asyncio.run(asyncio.wait_for(main(), 60))


async def stand_in_forwarder(primary):
    """What `ragon relay-forward` does: loopback plain in, TLS under the primary's CA out."""

    async def pipe(source, sink):
        with contextlib.suppress(OSError, ConnectionError):
            while chunk := await source.read(65536):
                sink.write(chunk)
                await sink.drain()
        with contextlib.suppress(OSError, ConnectionError, RuntimeError):
            sink.write_eof()

    async def one(reader, writer):
        carried.append(1)
        up_reader, up_writer = await primary.tls()
        await asyncio.gather(pipe(reader, up_writer), pipe(up_reader, writer))
        writer.close()
        up_writer.close()

    carried: list[int] = []
    server = await asyncio.start_server(one, "127.0.0.1", 0)

    async def stop():
        server.close()
        assert len(carried) >= 2  # the enrolment and the host socket both went through it

    return server.sockets[0].getsockname()[1], stop


async def binary_forwarder(primary, tmp_path):
    """`ragon relay-forward --port P --to https://localhost:<gate>` under a home that pins the CA."""
    home = tmp_path / "ragon-home"
    (home / "nodes" / "primary-t15").mkdir(parents=True)
    (home / "nodes" / "primary-t15" / "ca.pem").write_text(Path(primary.ca).read_text())
    (home / "auth.json").write_text(
        json.dumps({"version": 2, "active": "primary-t15", "entries": {"primary-t15": {}}})
    )
    probe = await asyncio.start_server(lambda _r, w: w.close(), "127.0.0.1", 0)
    port = probe.sockets[0].getsockname()[1]
    probe.close()
    await probe.wait_closed()
    process = await asyncio.create_subprocess_exec(
        relay_forward_binary(),
        "relay-forward",
        "--port",
        str(port),
        "--to",
        f"https://localhost:{primary.port}",
        env={**os.environ, "CODEX_HOME": str(home)},
        stdout=subprocess.PIPE,
        stderr=subprocess.PIPE,
    )
    line = await asyncio.wait_for(process.stdout.readline(), 20)
    assert line.startswith(b"Forwarding 127.0.0.1:"), line + await process.stderr.read()

    async def stop():
        process.terminate()
        await process.wait()

    return port, stop


async def one_turn(controller, host):
    """initialize, thread/start, turn/start, the approval answered, the turn completed."""
    assert "result" in await controller.call(
        "initialize", {"clientInfo": {"name": "codex_cli_rs", "version": "0"}}
    )
    thread_id = (await controller.call("thread/start"))["result"]["thread"]["id"]
    assert (await controller.call("turn/start", {"threadId": thread_id, "input": []}))["result"][
        "turn"
    ]["status"] == "inProgress"
    assert (await controller.until(controller.method("turn/started")))["params"][
        "threadId"
    ] == thread_id
    ask = await controller.until(controller.method(APPROVAL))
    await controller.link.send({"id": ask["id"], "result": {"decision": "accept"}})
    assert (await controller.until(controller.method("serverRequest/resolved")))["params"][
        "requestId"
    ] == ask["id"]
    done = await controller.until(controller.method("turn/completed"))
    assert done["params"]["turn"]["status"] == "completed"
    assert [m["method"] for _k, m in host.seen if "method" in m][:3] == [
        "initialize",
        "thread/start",
        "turn/start",
    ]
    return thread_id


# -- T15 -----------------------------------------------------------------------------------------


def test_t15_a_ragon_host_linked_directly_is_driven_by_its_owner(tmp_path):
    async def body(primary, host, server_id):
        status, controller = await primary.attach("owner")
        assert status == 101
        await one_turn(controller, host)
        listing = await host.http("GET", "/ragon/v1/control/hosts", primary.tokens["owner"])
        assert listing == (200, {"hosts": [listing[1]["hosts"][0]]})
        assert (
            listing[1]["hosts"][0]["server_id"] == server_id and listing[1]["hosts"][0]["connected"]
        )

    run(body, tmp_path)


def test_t15_an_unmodified_codex_host_through_a_loopback_forwarder(tmp_path):
    async def body(primary, host, _server_id):
        status, controller = await primary.attach("owner")
        assert status == 101
        await one_turn(controller, host)

    run(body, tmp_path, host_via="forwarder")


def relay_forward_binary():
    """`RAGON_BIN` when it names a ragon that has `relay-forward` (an older one answers otherwise)."""
    path = os.environ.get("RAGON_BIN")
    if not path:
        return None
    try:
        probe = subprocess.run(
            [path, "relay-forward", "--help"], capture_output=True, timeout=20, check=False
        )
    except (OSError, subprocess.TimeoutExpired):
        return None
    return path if b"ragon relay-forward" in probe.stdout else None


@pytest.mark.installed_binary
def test_t15_a_host_through_the_ragon_relay_forward_binary(tmp_path):
    if relay_forward_binary() is None:
        # The release build sets REQUIRE: the ragon it just built must have `relay-forward`, a
        # skip there would let the whole wire (host -> relay-forward -> gate) ship untested.
        message = "RAGON_BIN names no ragon with relay-forward"
        if os.environ.get("RAGON_REQUIRE_RELAY_FORWARD") == "1":
            pytest.fail(message)
        pytest.skip(message)

    async def body(primary, host, _server_id):
        status, controller = await primary.attach("owner")
        assert status == 101
        await one_turn(controller, host)

    run(body, tmp_path, host_via="binary")


def test_t15_a_controller_that_drops_mid_turn_reconnects_and_resumes_the_thread(tmp_path):
    async def body(primary, host, _server_id):
        _, first = await primary.attach("owner")
        await first.call("initialize", {"clientInfo": {"name": "codex_cli_rs", "version": "0"}})
        thread_id = (await first.call("thread/start"))["result"]["thread"]["id"]
        await first.call("turn/start", {"threadId": thread_id, "input": []})
        ask = await first.until(first.method(APPROVAL))
        first.writer.transport.abort()  # the network goes away: no close frame
        gone = await asyncio.wait_for(host.closed.get(), 5)
        assert all(gone not in thread["subs"] for thread in host.threads.values())

        # Codex's TUI reconnect: a fresh connection, initialize, thread/resume (F13).
        status, second = await primary.attach("owner")
        assert status == 101
        await second.call("initialize", {"clientInfo": {"name": "codex_cli_rs", "version": "0"}})
        resumed = await second.call("thread/resume", {"threadId": thread_id})
        assert resumed["result"]["thread"]["turns"] == [{"id": "tu-1", "status": "inProgress"}]
        again = await second.until(second.method(APPROVAL))
        assert again["id"] == ask["id"] and again["params"]["turnId"] == "tu-1"
        await second.link.send({"id": again["id"], "result": {"decision": "accept"}})
        assert (await second.until(second.method("turn/completed")))["params"][
            "threadId"
        ] == thread_id

    run(body, tmp_path)


def test_t15_an_admin_watches_read_only_end_to_end_with_both_audit_lines(tmp_path):
    async def body(primary, host, server_id):
        _, owner = await primary.attach("owner")
        await owner.call("initialize", {"clientInfo": {"name": "codex_cli_rs", "version": "0"}})
        thread_id = (await owner.call("thread/start"))["result"]["thread"]["id"]

        assert (await primary.attach("other", watch=server_id))[0] == 403
        status, watcher = await primary.attach("admin", watch=server_id)
        assert status == 101
        assert [line["action"] for line in primary.audit()] == ["session.watch.start"]
        assert "result" in await watcher.call(
            "initialize", {"clientInfo": {"name": "ragon", "version": "0"}}
        )

        await owner.call("turn/start", {"threadId": thread_id, "input": []})
        live = await watcher.until(watcher.method("turn/started"))
        assert live["params"]["threadId"] == thread_id

        before = len(host.seen)
        for method in (
            "turn/start",
            "command/exec",
            "fs/readFile",
            "config/batchWrite",
            "thread/resume",
        ):
            refused = await watcher.call(method, {"threadId": thread_id})
            assert refused["error"]["code"] == -32600, (method, refused)
        assert len(host.seen) == before  # nothing the watcher may not send reached the host

        ask = await owner.until(owner.method(APPROVAL))
        await owner.link.send({"id": ask["id"], "result": {"decision": "accept"}})
        assert (await watcher.until(watcher.method("turn/completed")))["params"][
            "threadId"
        ] == thread_id

        await watcher.link.close()
        for _ in range(100):
            if len(primary.audit()) == 2:
                break
            await asyncio.sleep(0.05)
        start, end = primary.audit()
        assert end["action"] == "session.watch.end"
        assert start["inputs"]["owner"] == end["inputs"]["owner"] == primary.ids["owner"]
        assert thread_id in end["inputs"]["threads"]

        # Another account without the header is not relayed to a host it does not own.
        status, _ = await primary.attach("other")
        assert status == 101 and len(host.seen) == before + 1  # only the owner's answer went

    run(body, tmp_path)


def installed_turn(binary, home, env):
    """Run the actual remote-session TUI and wait for the host's model response."""
    import pexpect

    with pexpect.spawn(
        binary,
        ["--remote", "--no-alt-screen", "--", "Return the paired host marker"],
        cwd=str(home),
        env={**env, "TERM": "xterm-256color"},
        dimensions=(32, 100),
        timeout=30,
    ) as terminal:
        queries = (b"\x1b[6n", b"\x1b[c", b"\x1b[?u")
        replies = (b"\x1b[1;1R", b"\x1b[?1;2c", b"\x1b[?0u")
        deadline = time.monotonic() + 30
        while True:
            match = terminal.expect_exact(
                [b"pairedhostmarker", *queries, pexpect.EOF],
                timeout=max(0, deadline - time.monotonic()),
            )
            if match == 0:
                return
            assert match <= len(queries), terminal.before[-1600:].decode(errors="replace")
            terminal.send(replies[match - 1])


async def relay_cli(binary, home, env, address, *args):
    process = await asyncio.create_subprocess_exec(
        binary,
        "relay",
        *args,
        "--address",
        address,
        cwd=home,
        env=env,
        stdout=asyncio.subprocess.PIPE,
        stderr=asyncio.subprocess.PIPE,
    )
    try:
        stdout, stderr = await asyncio.wait_for(process.communicate(), 25)
    finally:
        if process.returncode is None:
            process.kill()
            await process.wait()
    # Start-up warnings go to stderr, so a success is judged by its stdout alone.
    return process.returncode, (stderr if process.returncode else stdout).decode().strip()


async def serve_host_app(host, app, done):
    """Carry one controller's relay envelopes to the real host app-server over stdio."""
    key, message = await host.requests.get()

    async def read_responses():
        while line := await app.stdout.readline():
            message = json.loads(line)
            await host.send(key, message)
            if message.get("method") == "turn/completed":
                done.set_result(message["params"]["turn"]["status"])

    responses = asyncio.create_task(read_responses())
    try:
        stream = key
        while stream == key:
            app.stdin.write(json.dumps(message).encode() + b"\n")
            await app.stdin.drain()
            stream, message = await host.requests.get()
        pytest.fail("the turn changed relay streams")
    finally:
        responses.cancel()
        await asyncio.gather(responses, return_exceptions=True)


class PairedAppHost(CodexHost):
    def __init__(self, dial, header):
        super().__init__(dial, header)
        self.requests = asyncio.Queue()

    async def handle(self, key, message):
        self.seq.setdefault(key, 0)
        self.requests.put_nowait((key, message))


def paired_client_environment(home, primary):
    env = environment(home)
    gate_state = Path(primary.gate.state_dir)
    (gate_state / "node.json").write_text(
        json.dumps(
            {
                "node_id": "test-primary",
                "name": "localhost",
                "primary_id": "test-primary",
                "primary_name": "localhost",
                "accounts": True,
            }
        )
    )
    codex_home = Path(env["CODEX_HOME"])
    (codex_home / "config.toml").write_text(f"[projects.'{home}']\ntrust_level = 'trusted'\n")
    pin = codex_home / "nodes" / "test-primary" / "ca.pem"
    pin.parent.mkdir(parents=True)
    pin.write_bytes(Path(primary.ca).read_bytes())
    (codex_home / "auth.json").write_text(
        json.dumps(
            {
                "version": 2,
                "active": "test-primary",
                "entries": {
                    "test-primary": {
                        "auth_mode": "chatgpt",
                        "tokens": {
                            **{
                                key: primary.owner_token_set[key]
                                for key in ("id_token", "access_token", "refresh_token")
                            },
                            "account_id": primary.ids["owner"],
                        },
                        "last_refresh": datetime.now(UTC).isoformat(),
                    }
                },
            }
        )
    )
    return env | {"DREAMFERENCE_VLLM_HOST": f"https://localhost:{primary.port}"}


async def start_paired_app(binary, home, model_port):
    env = environment(home, model_port)
    return await asyncio.create_subprocess_exec(
        binary,
        "app-server",
        cwd=home,
        env=env,
        stdin=asyncio.subprocess.PIPE,
        stdout=asyncio.subprocess.PIPE,
        stderr=asyncio.subprocess.DEVNULL,
    )


async def revoke_paired_host(relay, host, server_id):
    assert await relay("revoke", server_id) == (0, f"Revoked {server_id}.")
    exit_code, listing = await relay("list")
    assert exit_code == 0 and listing.startswith("No hosts.")
    await asyncio.wait_for(asyncio.shield(host.task), 5)
    status, _, writer = await host.upgrade()
    writer.close()
    await writer.wait_closed()
    assert status == 404  # The device no longer has a registered host.


async def prove_paired_host(binary, tmp_path, enabled):
    model = await MockModel(text="pairedhostmarker").start()
    primary = await Primary(tmp_path).start(model.port)
    if enabled:
        (Path(primary.gate.state_dir) / "config.toml").write_text(
            "[features]\nremote_sessions = true\n"
        )
    home = tmp_path / "controller"
    env = paired_client_environment(home, primary)
    address = f"wss://localhost:{primary.port}/"
    host = PairedAppHost(primary.tls, f"localhost:{primary.port}")

    async def relay(*args):
        return await relay_cli(binary, home, env, address, *args)

    try:
        server_id = await host.enrol(primary.tokens["owner"])
        await host.link()
        status, pair = await host.http(
            "POST", PREFIX + "/pair", host.enrolled["remote_control_token"], b"{}"
        )
        assert status == 200
        code = pair["pairing_code"]
        if enabled:
            # Until the controller claims this code, an available host cannot take its session.
            status, unpaired = await primary.attach("owner")
            assert status == 101
            assert primary.app.heads, "the unpaired host took the controller's session"
            unpaired.writer.close()
            await unpaired.writer.wait_closed()
            assert await relay("claim", code) == (0, "Paired laptop.")
            assert await relay("list") == (0, f"{server_id}  laptop  paired, linked")
        else:
            for args in (("claim", code), ("list",), ("revoke", server_id)):
                exit_code, message = await relay(*args)
                assert exit_code == 1
                assert "switched off" in message and "remote_sessions = true" in message
        app = await start_paired_app(binary, tmp_path / "host", model.port)
        done = asyncio.get_running_loop().create_future()
        forwarding = asyncio.create_task(serve_host_app(host, app, done))
        try:
            await asyncio.to_thread(installed_turn, binary, home, env)
            assert await asyncio.wait_for(done, 5) == "completed"
            assert any(m["method"] == "turn/start" for _, m in host.seen if "method" in m)
            assert (
                sum(b"Return the paired host marker" in request for request in model.requests) == 1
            )
            if enabled:
                await revoke_paired_host(relay, host, server_id)
        finally:
            forwarding.cancel()
            await asyncio.gather(forwarding, return_exceptions=True)
            if app.returncode is None:
                app.kill()
            await app.wait()
    finally:
        await host.stop()
        await primary.stop()
        await model.stop()


def installed_client():
    """`RAGON_BIN` when the paired-session cases can run.

    Otherwise a skip, or a failure when RAGON_REQUIRE_PAIRED_SESSION asks for them (the release build).
    """
    binary = os.environ.get("RAGON_BIN")
    if not binary or not Path(binary).is_file():
        message = "RAGON_BIN names no installed ragon client"
    elif importlib.util.find_spec("pexpect") is None:
        message = "pexpect is not installed: it drives the client's terminal"
    else:
        return binary
    if os.environ.get("RAGON_REQUIRE_PAIRED_SESSION") == "1":
        pytest.fail(message)
    pytest.skip(message)


@pytest.mark.installed_binary
@pytest.mark.parametrize("enabled", [True, False], ids=["on", "default-off"])
def test_installed_remote_session_pairs_and_revokes_a_host(tmp_path, enabled):
    asyncio.run(asyncio.wait_for(prove_paired_host(installed_client(), tmp_path, enabled), 90))


@pytest.mark.parametrize("missing", ["binary", "pexpect"])
@pytest.mark.parametrize("required", [True, False], ids=["required", "optional"])
def test_a_missing_paired_session_tool_fails_the_release_and_skips_elsewhere(
    tmp_path, monkeypatch, missing, required
):
    binary = tmp_path / "ragon"
    if missing == "pexpect":
        binary.touch()
    monkeypatch.setattr(
        importlib.util, "find_spec", lambda name: None if name == missing else object()
    )
    monkeypatch.setenv("RAGON_BIN", str(binary))
    monkeypatch.setenv("RAGON_REQUIRE_PAIRED_SESSION", "1" if required else "")
    outcome = pytest.fail.Exception if required else pytest.skip.Exception
    with pytest.raises(outcome, match="pexpect" if missing == "pexpect" else "RAGON_BIN"):
        installed_client()


def test_the_release_build_requires_the_paired_session_cases():
    """Tracker #868: the release step ran this file with both paired-session cases skipped."""
    workflow = Path(__file__).resolve().parent.parent / ".github/workflows/release-build.yml"
    (step,) = [
        step
        for job in yaml.safe_load(workflow.read_text(encoding="utf-8"))["jobs"].values()
        for step in job.get("steps", [])
        if "tests/test_remote_control_t15.py" in step.get("run", "")
    ]
    assert step["env"]["RAGON_REQUIRE_PAIRED_SESSION"] == "1"
    assert step["env"]["RAGON_REQUIRE_RELAY_FORWARD"] == "1"
    install = next(line for line in step["run"].splitlines() if line.startswith("pip install"))
    assert "pexpect" in install.split()
    assert 'export RAGON_BIN="$bin/ragon"' in step["run"]
    assert not step.get("continue-on-error")
