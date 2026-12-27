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
import shutil
import ssl
import subprocess
import tempfile
import threading
import time
from pathlib import Path

import pytest
import yaml
from remote_conform import MockModel, app_server, environment
from test_model_gate_session_ws import AppServer

from dreamference.accounts import AccountsService, AccountsStore
from dreamference.accounts.accounts_control_watch import AccountsControlWatch
from dreamference.audit.admin_audit import AdminAudit
from dreamference.vllm_server import model_gate_router as router
from dreamference.vllm_server.model_gate_exec_registry import FEATURE_FILE
from dreamference.vllm_server.model_gate_service import ModelGateService
from dreamference.vllm_server.model_gate_tls import SERVER_CERT, SERVER_KEY, ModelGateTls

PREFIX = "/backend-api/wham/remote/control/server"
CLIENT_ID = "app_EMoamEEZ73f0CkXaXp7hrann"
APPROVAL = "item/commandExecution/requestApproval"
PRIMARY_ID = "primary-t15"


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


def short_socket_dir() -> Path:
    """A private folder with a short path for a unix socket, whatever TMPDIR is (#3451)."""
    base = "/tmp" if os.name == "posix" and Path("/tmp").is_dir() else None
    return Path(tempfile.mkdtemp(prefix="t15-", dir=base))


class Primary:
    """The real accounts service on a thread and the real gate over TLS in this process."""

    def __init__(self, tmp_path, *, model_port: int = 9):
        self.tmp = tmp_path
        self.model_port = model_port
        store = AccountsStore(
            tmp_path / "accounts.db", primary_name="localhost", audit_sink=lambda _l: None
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
        self.entries = {}
        stamp = time.strftime("%Y-%m-%dT%H:%M:%SZ", time.gmtime())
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
            self.entries[who] = {
                "auth_mode": "chatgpt",
                "OPENAI_API_KEY": None,
                "tokens": {
                    "id_token": tokens["id_token"],
                    "access_token": tokens["access_token"],
                    "refresh_token": tokens["refresh_token"],
                    "account_id": self.ids[who],
                },
                "last_refresh": stamp,
            }
        self.httpd = AccountsService.server(oauth, port=0)
        threading.Thread(target=self.httpd.serve_forever, daemon=True).start()

    async def start(self, model_port: int | None = None, *, app_socket: str | None = None):
        folder = ModelGateTls.ensure(self.tmp / "tls", ["localhost"])
        gate_dir = self.tmp / "gate"
        gate_dir.mkdir()
        assert ModelGateTls.stage(folder, gate_dir)
        self.ca = str(folder / "ca.pem")
        state = self.tmp / "state"
        state.mkdir()
        (state / "node.json").write_text(
            json.dumps(
                {
                    "node_id": PRIMARY_ID,
                    "name": "localhost",
                    "primary_id": PRIMARY_ID,
                    "primary_name": "localhost",
                    "accounts": True,
                }
            ),
            encoding="utf-8",
        )
        if app_socket is None:
            # A unix socket path holds about 100 bytes: bind in a short folder, not under a long
            # TMPDIR (#3451).
            self.sock_dir = short_socket_dir()
            socket_path = str(self.sock_dir / "app.sock")
            self.app = AppServer(socket_path)
            await self.app.start()
        else:
            self.app = None
            socket_path = app_socket
        self.gate = ModelGateService(
            ("127.0.0.1", 0),
            ("127.0.0.1", self.model_port if model_port is None else model_port),
            str(state),
            accounts=("127.0.0.1", self.httpd.server_address[1]),
            tls_dir=str(gate_dir / "tls"),
            app_server_socket=socket_path,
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
        if self.app is not None:
            await self.app.stop()
        if getattr(self, "sock_dir", None) is not None:
            shutil.rmtree(self.sock_dir, ignore_errors=True)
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
    """`RAGON_BIN` or `RAGON_CONFORM_RAGON` when it names a ragon with `relay-forward`."""
    path = os.environ.get("RAGON_BIN") or os.environ.get("RAGON_CONFORM_RAGON")
    if not path or not Path(path).is_file():
        return None
    try:
        probe = subprocess.run(
            [path, "relay-forward", "--help"], capture_output=True, timeout=20, check=False
        )
    except (OSError, subprocess.TimeoutExpired):
        return None
    return path if b"ragon relay-forward" in probe.stdout else None


def require_ragon_binary() -> str:
    """Returns the built `ragon` binary, failing when a CI require switch is set."""
    binary = relay_forward_binary()
    if binary is not None:
        return binary
    message = "RAGON_BIN / RAGON_CONFORM_RAGON names no ragon with relay-forward"
    if (
        os.environ.get("RAGON_REQUIRE_RELAY_FORWARD") == "1"
        or os.environ.get("RAGON_REQUIRE_CONFORM") == "1"
    ):
        pytest.fail(message)
    pytest.skip(message)


@pytest.mark.installed_binary
def test_t15_a_host_through_the_ragon_relay_forward_binary(tmp_path):
    require_ragon_binary()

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


def _pinned_home(root: Path, primary: Primary, who: str, *, pin_text: str | None = "valid") -> Path:
    root.mkdir(mode=0o700, exist_ok=True)
    ragon_dir = root / "ragon"
    ragon_dir.mkdir(mode=0o700, exist_ok=True)
    if pin_text is not None:
        pin_dir = ragon_dir / "nodes" / PRIMARY_ID
        pin_dir.mkdir(parents=True, exist_ok=True)
        content = Path(primary.ca).read_text(encoding="utf-8") if pin_text == "valid" else pin_text
        (pin_dir / "ca.pem").write_text(content, encoding="utf-8")
    state = {"version": 2, "active": PRIMARY_ID, "entries": {PRIMARY_ID: primary.entries[who]}}
    (ragon_dir / "auth.json").write_text(json.dumps(state), encoding="utf-8")
    return ragon_dir


def _run_ragon(
    ragon_bin: str, args: list[str], home: Path, extra_env: dict[str, str]
) -> tuple[int, str]:
    scratch_tmp = home / "tmp"
    scratch_tmp.mkdir(mode=0o700, exist_ok=True)
    keep = {k: v for k, v in os.environ.items() if k in ("PATH", "LANG", "TZ")}
    env = {
        **keep,
        "HOME": str(home),
        "CODEX_HOME": str(home / "ragon"),
        "TMPDIR": str(scratch_tmp),
        "RUST_LOG": "off",
        **extra_env,
    }
    done = subprocess.run(
        [ragon_bin, *args],
        env=env,
        stdin=subprocess.DEVNULL,
        stdout=subprocess.PIPE,
        stderr=subprocess.STDOUT,
        text=True,
        timeout=30,
        check=False,
    )
    return done.returncode, done.stdout


async def _squatter_server(tmp_path: Path):
    folder = ModelGateTls.ensure(tmp_path / "squatter-tls", ["localhost"])
    ctx = ssl.SSLContext(ssl.PROTOCOL_TLS_SERVER)
    ctx.load_cert_chain(str(folder / SERVER_CERT), str(folder / SERVER_KEY))
    seen: list[bytes] = []

    async def handle(reader: asyncio.StreamReader, writer: asyncio.StreamWriter) -> None:
        with contextlib.suppress(OSError, ssl.SSLError, asyncio.IncompleteReadError):
            data = await asyncio.wait_for(reader.read(4096), 2)
            if data:
                seen.append(data)
        writer.close()

    server = await asyncio.start_server(handle, "127.0.0.1", 0, ssl=ctx)
    return server, server.sockets[0].getsockname()[1], seen


async def _verify_attach_checks(ragon_bin: str, primary: Primary, tmp_path: Path) -> None:
    owner_home = tmp_path / "owner-check"
    _pinned_home(owner_home, primary, "owner")
    rc, out = await asyncio.to_thread(
        _run_ragon,
        ragon_bin,
        ["node", "remote", "attach-check", f"wss://localhost:{primary.port}/"],
        owner_home,
        {},
    )
    assert rc == 0, out
    assert f"accepted a session connection for the primary {PRIMARY_ID}" in out, out

    unpinned_home = tmp_path / "unpinned-check"
    _pinned_home(unpinned_home, primary, "owner", pin_text=None)
    rc, out = await asyncio.to_thread(
        _run_ragon,
        ragon_bin,
        ["node", "remote", "attach-check", f"wss://localhost:{primary.port}/"],
        unpinned_home,
        {},
    )
    assert rc != 0 and "No certificate is pinned" in out, out

    bad_pin_home = tmp_path / "bad-pin-check"
    _pinned_home(bad_pin_home, primary, "owner", pin_text="not-a-certificate")
    rc, out = await asyncio.to_thread(
        _run_ragon,
        ragon_bin,
        ["node", "remote", "attach-check", f"wss://localhost:{primary.port}/"],
        bad_pin_home,
        {},
    )
    assert rc != 0 and "not exactly one certificate" in out, out

    rc, out = await asyncio.to_thread(
        _run_ragon,
        ragon_bin,
        ["node", "remote", "attach-check", "ws://192.0.2.1:8000/"],
        owner_home,
        {},
    )
    assert rc != 0 and "plain ws://" in out, out

    squatter, squatter_port, squatter_seen = await _squatter_server(tmp_path)
    try:
        rc, out = await asyncio.to_thread(
            _run_ragon,
            ragon_bin,
            ["node", "remote", "attach-check", f"wss://localhost:{squatter_port}/"],
            owner_home,
            {},
        )
    finally:
        squatter.close()
    assert rc != 0 and "Could not connect and verify the node" in out, out
    assert squatter_seen == [], squatter_seen


async def _verify_primary_remote_subcommands(
    ragon_bin: str, primary: Primary, tmp_path: Path
) -> None:
    status, controller = await primary.attach("owner")
    assert status == 101 and controller is not None
    await controller.call("initialize", {"clientInfo": {"name": "codex_cli_rs", "version": "0"}})
    thread_id = (await controller.call("thread/start"))["result"]["thread"]["id"]
    await controller.call(
        "turn/start",
        {"threadId": thread_id, "input": [{"type": "text", "text": "hi", "text_elements": []}]},
    )
    done = await controller.until(controller.method("turn/completed"))
    assert done["params"]["turn"]["status"] == "completed"

    client_home = tmp_path / "owner-cli"
    _pinned_home(client_home, primary, "owner")
    env = {
        "CODEX_CA_CERTIFICATE": primary.ca,
        "CONFORM_OWNER_TOKEN": primary.tokens["owner"],
    }
    remote_args = [
        "--remote",
        f"wss://localhost:{primary.port}/",
        "--remote-auth-token-env",
        "CONFORM_OWNER_TOKEN",
    ]
    rc, out = await asyncio.to_thread(
        _run_ragon, ragon_bin, ["archive", thread_id, *remote_args], client_home, env
    )
    assert rc == 0, out
    archived = (await controller.call("thread/list", {"archived": True}))["result"]["data"]
    assert any(item["id"] == thread_id for item in archived), archived

    rc, out = await asyncio.to_thread(
        _run_ragon, ragon_bin, ["unarchive", thread_id, *remote_args], client_home, env
    )
    assert rc == 0, out
    active = (await controller.call("thread/list", {"archived": False}))["result"]["data"]
    assert any(item["id"] == thread_id for item in active), active
    await controller.link.close()


async def _gate_get_json(primary: Primary, path: str, who: str) -> tuple[int, dict]:
    reader, writer = await primary.tls()
    writer.write(
        (
            f"GET {path} HTTP/1.1\r\nHost: localhost:{primary.port}\r\n"
            f"Authorization: Bearer {primary.tokens[who]}\r\nConnection: close\r\n\r\n"
        ).encode()
    )
    await writer.drain()
    raw = await asyncio.wait_for(reader.read(), 10)
    writer.close()
    return int(raw.split(b" ")[1]), json.loads(raw.partition(b"\r\n\r\n")[2] or b"null")


def _spawn_real_remote_control(ragon_bin: str, primary: Primary, host_root: Path):
    ragon_dir = _pinned_home(host_root, primary, "owner")
    scratch_tmp = host_root / "rc-tmp"
    scratch_tmp.mkdir(mode=0o700, exist_ok=True)
    trust = host_root / "trust.pem"
    sys_bundle = Path("/etc/ssl/certs/ca-certificates.crt")
    prefix = sys_bundle.read_text(encoding="utf-8") + "\n" if sys_bundle.is_file() else ""
    trust.write_text(prefix + Path(primary.ca).read_text(encoding="utf-8"), encoding="utf-8")
    keep = {k: v for k, v in os.environ.items() if k in ("PATH", "LANG", "TZ")}
    env = {
        **keep,
        "HOME": str(host_root),
        "CODEX_HOME": str(ragon_dir),
        "TMPDIR": str(scratch_tmp),
        "DREAMFERENCE_VLLM_HOST": f"https://localhost:{primary.port}",
        "SSL_CERT_FILE": str(trust),
        "CODEX_CA_CERTIFICATE": str(ragon_dir / "nodes" / PRIMARY_ID / "ca.pem"),
        "RUST_LOG": "off",
    }
    log_path = host_root / "remote-control.log"
    log_file = log_path.open("w", encoding="utf-8")
    preexec = (lambda: os.umask(0o022)) if hasattr(os, "umask") and os.name != "nt" else None
    proc = subprocess.Popen(
        [ragon_bin, "remote-control"],
        env=env,
        stdin=subprocess.DEVNULL,
        stdout=log_file,
        stderr=subprocess.STDOUT,
        preexec_fn=preexec,
    )
    return proc, log_file, log_path


async def _wait_for_connected_host(primary: Primary, proc, log_path: Path) -> str:
    for _ in range(150):
        if proc.poll() is not None:
            tail = log_path.read_text(encoding="utf-8", errors="replace")[-600:]
            raise AssertionError(f"ragon remote-control exited ({proc.returncode}): {tail}")
        status, listing = await _gate_get_json(primary, "/ragon/v1/control/hosts", "owner")
        hosts = [h for h in (listing or {}).get("hosts", []) if h.get("connected")]
        if status == 200 and hosts:
            return str(hosts[0]["server_id"])
        await asyncio.sleep(0.2)
    tail = log_path.read_text(encoding="utf-8", errors="replace")[-600:]
    raise AssertionError(f"ragon remote-control did not connect in time: {tail}")


async def _verify_real_remote_control_and_watch(
    ragon_bin: str, primary: Primary, tmp_path: Path
) -> None:
    proc, log_file, log_path = _spawn_real_remote_control(
        ragon_bin, primary, tmp_path / "real-rc-host"
    )
    try:
        server_id = await _wait_for_connected_host(primary, proc, log_path)
        status, controller = await primary.attach("owner")
        assert status == 101 and controller is not None
        await controller.call(
            "initialize", {"clientInfo": {"name": "codex_cli_rs", "version": "0"}}
        )
        thread_id = (await controller.call("thread/start"))["result"]["thread"]["id"]
        await controller.call(
            "turn/start",
            {"threadId": thread_id, "input": [{"type": "text", "text": "t15-real"}]},
        )
        completed = await asyncio.wait_for(
            controller.until(controller.method("turn/completed")), 30
        )
        assert completed["params"]["turn"]["status"] == "completed"
        controller.writer.transport.abort()
        await asyncio.sleep(0.5)

        status, resumed_ctl = await primary.attach("owner")
        assert status == 101 and resumed_ctl is not None
        await resumed_ctl.call(
            "initialize", {"clientInfo": {"name": "codex_cli_rs", "version": "0"}}
        )
        resumed = await resumed_ctl.call("thread/resume", {"threadId": thread_id})
        assert resumed["result"]["thread"]["id"] == thread_id

        admin_home = tmp_path / "admin-watch-cli"
        _pinned_home(admin_home, primary, "admin")
        rc, out = await asyncio.to_thread(
            _run_ragon,
            ragon_bin,
            [
                "archive",
                thread_id,
                "--remote",
                f"wss://localhost:{primary.port}/",
                "--watch",
                server_id,
                "--remote-auth-token-env",
                "CONFORM_ADMIN_TOKEN",
            ],
            admin_home,
            {"CONFORM_ADMIN_TOKEN": primary.tokens["admin"]},
        )
        assert rc != 0, out
        for _ in range(100):
            if len(primary.audit()) >= 2:
                break
            await asyncio.sleep(0.05)
        actions = [entry["action"] for entry in primary.audit()]
        assert actions[:2] == ["session.watch.start", "session.watch.end"], actions
        active = (await resumed_ctl.call("thread/list", {"archived": False}))["result"]["data"]
        assert any(item["id"] == thread_id for item in active), active
        await resumed_ctl.link.close()
    finally:
        log_file.close()
        proc.terminate()
        try:
            proc.wait(10)
        except subprocess.TimeoutExpired:
            proc.kill()
            proc.wait()


@pytest.mark.installed_binary
def test_t15_real_ragon_attach_check_and_remote_watch_against_primary(tmp_path):
    ragon_bin = require_ragon_binary()

    async def main() -> None:
        model = await MockModel().start()
        sock_dir = short_socket_dir()
        sock = sock_dir / "app.sock"
        app_home = tmp_path / "primary-app-home"
        app_home.mkdir(mode=0o700)
        try:
            with app_server(
                ragon_bin,
                app_home,
                "--listen",
                f"unix://{sock}",
                wait_for=sock.exists,
                model_port=model.port,
            ):
                primary = await Primary(tmp_path, model_port=model.port).start(app_socket=str(sock))
                try:
                    await _verify_attach_checks(ragon_bin, primary, tmp_path)
                    await _verify_primary_remote_subcommands(ragon_bin, primary, tmp_path)
                    await _verify_real_remote_control_and_watch(ragon_bin, primary, tmp_path)
                finally:
                    await primary.stop()
        finally:
            await model.stop()
            shutil.rmtree(sock_dir, ignore_errors=True)

    asyncio.run(asyncio.wait_for(main(), 120))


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
    """The client's environment: the primary's certificate pinned, its owner signed in."""
    env = environment(home)
    codex_home = Path(env["CODEX_HOME"])
    (codex_home / "config.toml").write_text(f"[projects.'{home}']\ntrust_level = 'trusted'\n")
    pin = codex_home / "nodes" / PRIMARY_ID / "ca.pem"
    pin.parent.mkdir(parents=True)
    pin.write_bytes(Path(primary.ca).read_bytes())
    entries = {PRIMARY_ID: primary.entries["owner"]}
    (codex_home / "auth.json").write_text(
        json.dumps({"version": 2, "active": PRIMARY_ID, "entries": entries})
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
        (Path(primary.gate.state_dir) / FEATURE_FILE).write_text('{"remote_sessions": true}')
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
