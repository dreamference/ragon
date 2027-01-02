"""The primary's door: one name and one port for everything (specs/DREAMFERENCE_FRONTDOOR.md §2.2).

systemd holds port 443 and hands the listening socket over, so this process runs as the node's
user and never as root (`cluster_door_setup.py` writes the two units). It ends TLS with the
certificate of the cluster's authority, reads the head of the one request a connection carries
and passes the connection on:

- the model API, sign-in and the node's own routes to the gate (`model_gate_service.py`),
- everything else to `ragon web`.

Both are reached through Unix sockets only this user can open, and a first line tells them who the
client is (`model_gate_door.py`). So a client on the network is never taken for a program on this
machine, which it would be over loopback TCP. After the head nothing is read or kept: answers,
uploads and web sockets stream through at the pace of the slower side.

One request for each connection: a second one down the same connection would go wherever the first
one went. A WebSocket keeps its connection to its end.
"""

import asyncio
import contextlib
import ipaddress
import json
import os
import re
import signal
import socket
import ssl
import sys
import threading
from pathlib import Path
from typing import Final

from dreamference.node.cluster_authority import TIMEOUT_S
from dreamference.node.cluster_authority_error import ClusterAuthorityError
from dreamference.node.cluster_name import ClusterName
from dreamference.node.cluster_name_publisher import ClusterNamePublisher
from dreamference.node.cluster_tls import GATE_PROOF_NAME, ClusterTls, ClusterTlsError, Generation
from dreamference.node.node_settings import NodeSettings
from dreamference.vllm_server.model_gate import GATE_DIR
from dreamference.vllm_server.model_gate_door import ModelGateDoor
from dreamference.vllm_server.model_gate_service import (
    AUTHORITY_HEADER,
    CA_PATH,
    CONTENT_LENGTH_HEADER,
    FRAMING_HEADERS,
    HEAD_LIMIT,
    HEALTH_PATHS,
    METHOD_GET,
    PEM_TYPE,
    READ_METHODS,
    READ_ONLY_PATHS,
    UPGRADE,
    WEBSOCKET_TOKEN,
    ModelGateService,
)
from dreamference.vllm_server.model_gate_tls import CA_CERT, ModelGateTls

# What the gate answers; every other path is the web page's. `test_cluster_door.py` compares the
# table with the routes both of them have.
GATE_PREFIXES: Final[tuple[str, ...]] = (
    "/v1",
    "/ragon/v1",
    "/oauth",
    "/.well-known",
    "/backend-api",
    "/cloud",
)
# The authority of the machine itself, which its model port shows and this door for the machine's name
# on the VPN. A client that first met the primary here knows the cluster's only (tracker #2321).
MACHINE_CA_PATH: Final[str] = "/ragon/v1/machine-ca.pem"
GATE_PATHS: Final[tuple[str, ...]] = (*READ_ONLY_PATHS, *HEALTH_PATHS)
# Below a gate's prefix, but the web page's own.
WEB_PATHS: Final[tuple[str, ...]] = ("/oauth/authorize",)
WEB_PREFIXES: Final[tuple[str, ...]] = ("/ragon/v1/export",)
# `ragon web` listens here for the door (`ragon-rs/web/src/door.rs`), below the home folder.
WEB_SOCKET: Final[str] = "~/.local/state/dreamference/door/web.sock"
FIRST_SYSTEMD_FD: Final[int] = 3
BUFFER: Final[int] = 1 << 16
HEAD_TIMEOUT_S: Final[float] = 30.0
CONNECT_TIMEOUT_S: Final[float] = 10.0
# How long a client may still send after its answer: closing at once would lose the answer of an
# upload that was refused halfway.
LINGER_S: Final[float] = 2.0
# How long open answers may go on once the door is told to stop. It takes nothing new meanwhile, so
# this is short, and below what `ClusterDoorSetup.restart` and the unit (TimeoutStopSec) wait.
STOP_S: Final[float] = 5.0
STOP_LOOK_S: Final[float] = 0.05
RETRY_S: Final[float] = 60.0
# Below the certificate's 60 days of renewal by far; a changed name is seen every minute.
RENEW_LOOK_S: Final[float] = 12 * 3600.0
# How long a start without a certificate that is valid now waits for the first look at it: the
# helper is asked for the trust and for the certificate, and may take `TIMEOUT_S` for each.
FIRST_LOOK_S: Final[float] = 2 * TIMEOUT_S + 10.0
HELLO_LOOK_S: Final[float] = 0.05
HELLO_LIMIT: Final[int] = 65536
# How many connections may wait for that look, and as many that have not said a name yet. Together
# less than a quarter of the files a process may have open (1024): the model gate needs the rest.
EARLY_LIMIT: Final[int] = 100
UNREAD: Final[str] = "unread"
WAITING: Final[str] = "waiting"
SERVED: Final[str] = "served"
# How often a node that is owed something is asked: one that was off gets it at its first contact.
CONTACT_S: Final[float] = 900.0
JSON_TYPE: Final[str] = "application/json"
HEAD_END: Final[bytes] = b"\r\n\r\n"
SCOPE: Final[re.Pattern[str]] = re.compile(r"%.*$")


class ClusterDoor:
    """The door's server."""

    def __init__(self, model_port: int, gate_dir: Path | None = None) -> None:
        """Sets up the door; `serve` starts it.

        Args:
            model_port: The model server's port, by which the gate's socket is named.
            gate_dir: The folder of the gate's state; the gate's own unless named.
        """
        self.gate_socket = ModelGateDoor.socket_path(gate_dir or GATE_DIR, model_port)
        self.web_socket = Path(WEB_SOCKET).expanduser()
        self.said = ""
        self.authority_unavailable = False
        self.clients: set[asyncio.StreamWriter] = set()
        self.looked = asyncio.Event()
        self.contact: threading.Thread | None = None

    @staticmethod
    def open_here() -> bool:
        """Tells whether this machine has a door: every one that follows no other primary (R3)."""
        from dreamference.node.node_primary_only import NodePrimaryOnly

        return NodeSettings.pinned_primary() is None and not NodePrimaryOnly.on()

    @classmethod
    def for_gate(cls, method: str, path: str, headers: list[tuple[bytes, bytes]]) -> bool:
        """Tells whether a request is the gate's; the web page's otherwise."""

        def below(prefixes: tuple[str, ...]) -> bool:
            return any(path == prefix or path.startswith(prefix + "/") for prefix in prefixes)

        if path in WEB_PATHS or below(WEB_PREFIXES):
            return False
        return (
            path in GATE_PATHS
            or below(GATE_PREFIXES)
            or ModelGateService.is_session_upgrade(method, path, headers)
        )

    @staticmethod
    def address(raw: tuple[object, ...]) -> tuple[str, int]:
        """Returns a socket's address without its scope, and an IPv4 one in its own form.

        Raises:
            ValueError: When it is no network address.
        """
        found = ipaddress.ip_address(SCOPE.sub("", str(raw[0])))
        mapped = getattr(found, "ipv4_mapped", None)
        return str(mapped or found), int(str(raw[1]))

    @staticmethod
    def head_for_web(head: bytes, headers: list[tuple[bytes, bytes]]) -> bytes:
        """Asks the web server to close after its answer, unless the request opens a WebSocket."""
        if dict(headers).get(UPGRADE, b"").lower() == WEBSOCKET_TOKEN:
            return head
        return ModelGateService.rewrite_head(head)

    async def handle(self, reader: asyncio.StreamReader, writer: asyncio.StreamWriter) -> None:
        """Serves one connection: one request, passed on whole."""
        self.clients.add(writer)
        try:
            if self.open_here():
                await self.serve_one(reader, writer)
        except (OSError, ValueError, TimeoutError, asyncio.IncompleteReadError):
            pass  # The client is gone or sent an incomplete request.
        finally:
            writer.close()
            with contextlib.suppress(OSError, TimeoutError):
                await asyncio.wait_for(writer.wait_closed(), CONNECT_TIMEOUT_S)
            self.clients.discard(writer)

    async def serve_one(self, reader: asyncio.StreamReader, writer: asyncio.StreamWriter) -> None:
        """Reads the request's head and answers it, or carries it to the gate or the web page.

        Raises:
            OSError: When the client is gone; also `TimeoutError` and `IncompleteReadError`.
        """
        try:
            head = await asyncio.wait_for(reader.readuntil(HEAD_END), HEAD_TIMEOUT_S)
        except asyncio.LimitOverrunError:
            await self.answer(writer, 431, "Request Header Fields Too Large", "too_large")
            return
        request = ModelGateService.parse_head(head)
        if request is None:
            await self.answer(writer, 400, "Bad Request", "bad_request")
            return
        method, path, headers = request
        head = ModelGateService.judged_head(head)
        try:
            pem = ClusterTls.authority_pem()
        except ClusterTlsError:
            if not self.authority_unavailable:
                self.authority_unavailable = True
                self.say("cluster authority is unavailable")
            await self.answer(writer, 503, "Service Unavailable", "cluster_unavailable")
            return
        self.authority_unavailable = False
        if path == CA_PATH and method in READ_METHODS:
            await ModelGateService.respond_raw(
                writer,
                (200, "OK", PEM_TYPE),
                pem.encode(),
                # The name this certificate covers, for the lines Admin shows (OP21).
                extra=[
                    ("X-Ragon-Lan-Web", f"https://{ClusterName.host()}"),
                    (
                        AUTHORITY_HEADER,
                        ModelGateTls.fingerprint(pem.encode()).replace(":", "").lower(),
                    ),
                ],
                head_only=method != METHOD_GET,
            )
            return
        if path == MACHINE_CA_PATH and method in READ_METHODS:
            await self.answer_machine_authority(writer, head_only=method != METHOD_GET)
            return
        gate = self.for_gate(method, path, headers)
        line = ModelGateDoor.greeting(
            self.address(writer.get_extra_info("peername")),
            self.address(writer.get_extra_info("sockname")),
            ModelGateTls.fingerprint(pem.encode()).replace(":", "").lower(),
        )
        loop = asyncio.get_running_loop()
        # A socket, not a stream: a stream that cannot write any more forgets what it has read, and
        # with it the answer of a server that refuses an upload before its end.
        with socket.socket(socket.AF_UNIX, socket.SOCK_STREAM) as server:
            server.setblocking(False)
            try:
                path_to = str(self.gate_socket if gate else self.web_socket)
                await asyncio.wait_for(loop.sock_connect(server, path_to), CONNECT_TIMEOUT_S)
            except (TimeoutError, OSError):
                code = "model_down" if gate else "web_down"
                await self.answer(writer, 503, "Service Unavailable", code)
                return
            with contextlib.suppress(BrokenPipeError, ConnectionResetError):
                await loop.sock_sendall(
                    server, line + (head if gate else self.head_for_web(head, headers))
                )
            await self.carry((reader, writer), server, self.body_length(headers))

    async def answer_machine_authority(
        self, writer: asyncio.StreamWriter, *, head_only: bool
    ) -> None:
        """Answers with the authority of the model port's certificate, which is public there too."""
        try:
            pem = (ModelGateTls.directory() / CA_CERT).read_bytes()
        except OSError:
            await self.answer(writer, 404, "Not Found", "no_certificate")
            return
        await ModelGateService.respond_raw(writer, (200, "OK", PEM_TYPE), pem, head_only=head_only)

    @staticmethod
    def body_length(headers: list[tuple[bytes, bytes]]) -> int | None:
        """Returns how many bytes follow the head; None when only the client knows."""
        named = dict(headers)
        if any(name in named for name in FRAMING_HEADERS if name != CONTENT_LENGTH_HEADER):
            return None
        length = named.get(CONTENT_LENGTH_HEADER, b"0")
        return int(length) if length.isdigit() else None

    @classmethod
    async def carry(
        cls,
        client: tuple[asyncio.StreamReader, asyncio.StreamWriter],
        server: socket.socket,
        owed: int | None,
    ) -> None:
        """Passes bytes both ways until the server has answered or the client has gone.

        Args:
            client: The client's connection.
            server: The gate's or the web page's.
            owed: The length of the request's body, None when it is not known.
        """
        loop = asyncio.get_running_loop()
        reader, writer = client
        sent = 0
        gone = False

        async def up() -> None:
            nonlocal sent, gone
            while data := await cls.read(reader):
                sent += len(data)
                try:
                    await loop.sock_sendall(server, data)
                except OSError:
                    return  # The server stopped reading; its answer is still to come.
            gone = True

        async def down() -> None:
            with contextlib.suppress(ConnectionResetError):
                while data := await loop.sock_recv(server, BUFFER):
                    writer.write(data)
                    await writer.drain()

        tasks = (asyncio.create_task(up()), asyncio.create_task(down()))
        try:
            await asyncio.wait(tasks, return_when=asyncio.FIRST_COMPLETED)
            if gone:
                return
            await tasks[1]
            tasks[0].cancel()
            await asyncio.wait(tasks[:1])
            if owed is not None and sent >= owed:
                return
            # Closing on a client that still sends would throw its answer away.
            with contextlib.suppress(TimeoutError):
                await asyncio.wait_for(cls.drop(reader), LINGER_S)
        finally:
            for task in tasks:
                task.cancel()
            await asyncio.gather(*tasks, return_exceptions=True)

    @staticmethod
    async def read(reader: asyncio.StreamReader) -> bytes:
        """Returns what the client sent next; nothing once it is gone, however it went."""
        try:
            return await reader.read(BUFFER)
        except OSError:
            return b""

    @classmethod
    async def drop(cls, reader: asyncio.StreamReader) -> None:
        """Reads the client to its end and keeps nothing."""
        while await cls.read(reader):
            pass

    MESSAGES: Final = {
        "too_large": "The request's headers are too large.",
        "bad_request": "This is not an HTTP request.",
        "cluster_unavailable": "The cluster authority is unavailable.",
        "no_certificate": "This machine's model port has no certificate.",
        "model_down": "The model server on the primary is not running or is still starting.",
        "web_down": "The web page on the primary is not running or is still starting.",
    }

    @classmethod
    async def answer(
        cls, writer: asyncio.StreamWriter, status: int, reason: str, code: str
    ) -> None:
        """Answers for a side that cannot."""
        body = json.dumps(
            {"error": {"message": cls.MESSAGES[code], "type": "server_error", "code": code}}
        ).encode()
        await ModelGateService.respond_raw(writer, (status, reason, JSON_TYPE), body)

    # -- the process -----------------------------------------------------------------------------

    @staticmethod
    def inherited() -> list[socket.socket]:
        """Returns the listening sockets systemd opened for this process.

        Raises:
            RuntimeError: When there is none: the door opens no port of its own.
        """
        count = os.environ.pop("LISTEN_FDS", "")
        if os.environ.pop("LISTEN_PID", "") != str(os.getpid()) or not count.isdecimal():
            raise RuntimeError("no socket from systemd (ragon-door.socket)")
        found = []
        for fd in range(FIRST_SYSTEMD_FD, FIRST_SYSTEMD_FD + int(count)):
            os.set_inheritable(fd, False)
            found.append(socket.socket(fileno=fd))
            found[-1].setblocking(False)
        return found

    def say(self, line: str) -> None:
        """Logs a line when it is news."""
        if line != self.said:
            self.said = line
            sys.stderr.write(f"door: {line}\n")

    async def keep_certificate(self) -> None:
        """Gets the door's certificate, renews it, and gets another when the names change.

        A machine that joined another cluster and left it between two looks has that cluster's
        authority in its trust file. So a look that finds other files than the last one had asks
        for its own again. A look that the clock holds (CR-14) is repeated until one renews.
        """
        from dreamference.node.cluster_certificate_timer import ClusterCertificateTimer
        from dreamference.node.node_certificate import NodeCertificate

        def files() -> Generation | None:
            try:
                return ClusterTls.generation()
            except ClusterTlsError:
                return None

        had: list[str] = []
        known: Generation | None = None
        waited = 0.0
        works, contacted = False, -CONTACT_S
        loop = asyncio.get_running_loop()
        while True:
            names = ClusterName.names()
            found = files()  # Before the certificate is made, so that a change meanwhile is seen.
            if not self.open_here():
                had, works = [], False  # Back as the primary, this machine needs one at once.
            elif names != had or found is None or found != known or waited >= RENEW_LOOK_S:
                works = False
                try:
                    await asyncio.to_thread(NodeCertificate.ensure_primary, names)
                    works, clock = True, ClusterCertificateTimer.clock()
                    had, known, waited = [] if clock else names, found, 0.0
                    self.say(f"open as https://{names[0]}" + (f"; {clock}" if clock else ""))
                except (ClusterAuthorityError, ClusterTlsError, OSError, ValueError) as error:
                    self.say(f"no certificate: {error}")
            self.looked.set()
            if works and loop.time() - contacted >= CONTACT_S:
                contacted = loop.time()
                self.contact_nodes()
            await asyncio.sleep(RETRY_S)
            waited += RETRY_S

    def contact_nodes(self) -> None:
        """Asks the nodes that are owed something, beside the door: no stop waits for a node."""
        from dreamference.node.node_certificate import NodeCertificate

        def ask() -> None:
            try:
                NodeCertificate.first_contact()
            except (ClusterTlsError, OSError, ValueError) as error:
                self.say(f"the nodes were not asked: {error}")

        if self.contact is None or not self.contact.is_alive():
            self.contact = threading.Thread(target=ask, daemon=True)
            self.contact.start()

    async def serve(self, listeners: list[socket.socket], *, publish: bool = True) -> None:
        """Serves until cancelled; then takes nothing new and gives open answers `STOP_S` to end.

        Args:
            listeners: Bound, listening sockets.
            publish: Whether the cluster's name goes on the network.

        Raises:
            asyncio.CancelledError: When the process is asked to end.
        """
        from dreamference.node.node_certificate import NodeCertificate

        context = ClusterTls.door_server_context(
            gate=ModelGateTls.directory(), vpn_name=ModelGateTls.vpn_name
        )
        servers: list[asyncio.Server] = []
        publisher = ClusterNamePublisher()
        tasks = [asyncio.create_task(self.keep_certificate())]
        early: dict[asyncio.Task[None], str] = {}
        try:
            if not NodeCertificate.works():
                await self.first_look(listeners, context, early)
            for listener in listeners:
                servers.append(
                    await asyncio.start_server(
                        self.handle,
                        sock=listener,
                        ssl=context,
                        ssl_handshake_timeout=HEAD_TIMEOUT_S,
                        limit=HEAD_LIMIT,
                    )
                )
            if publish:
                tasks.append(asyncio.create_task(asyncio.to_thread(publisher.run)))
            # The servers accept already. A cancelled `serve_forever` treats open connections
            # differently in each Python: 3.12 waits for all of them, 3.13 closes them at once.
            await asyncio.gather(*tasks)
        finally:
            for server in servers:
                server.close()
            publisher.stop()
            for task in (*tasks, *early):
                task.cancel()
            await self.end_clients()

    async def first_look(
        self,
        listeners: list[socket.socket],
        context: ssl.SSLContext,
        early: dict[asyncio.Task[None], str],
    ) -> None:
        """Waits for the first look: the first client waits too, and meets the new pair (CR-9)."""
        opened = asyncio.Event()
        accepting = [
            asyncio.create_task(self.accept_early(listener, context, opened, early))
            for listener in listeners
        ]
        try:
            with contextlib.suppress(TimeoutError):
                await asyncio.wait_for(self.looked.wait(), FIRST_LOOK_S)
        finally:
            for task in accepting:
                task.cancel()
        opened.set()

    async def accept_early(
        self,
        listener: socket.socket,
        context: ssl.SSLContext,
        opened: asyncio.Event,
        early: dict[asyncio.Task[None], str],
    ) -> None:
        """Takes connections while there is no certificate that works, until it is cancelled.

        With too many that say nothing the oldest is closed, so the name of a new one is still read.
        """
        listener.setblocking(False)
        while True:
            try:
                link, _ = await asyncio.get_running_loop().sock_accept(listener)
            except OSError:  # That client is gone, or there are too many.
                await asyncio.sleep(HELLO_LOOK_S)
                continue
            task = asyncio.create_task(self.serve_early(link, context, opened, early))
            early[task] = UNREAD
            task.add_done_callback(early.pop)
            silent = [each for each, stage in early.items() if stage == UNREAD]
            if len(silent) > EARLY_LIMIT:
                early[silent[0]] = SERVED
                silent[0].cancel()
            # It starts now: one that never started would not close its link.
            await asyncio.sleep(0)

    async def serve_early(
        self,
        link: socket.socket,
        context: ssl.SSLContext,
        opened: asyncio.Event,
        early: dict[asyncio.Task[None], str],
    ) -> None:
        """Serves a client of the model port's certificate at once, and another once it is open.

        One more than `EARLY_LIMIT` that would wait is closed at once.
        """
        task = asyncio.current_task()
        assert task is not None
        try:
            name = await asyncio.wait_for(self.asked_name(link), HEAD_TIMEOUT_S)
            early[task] = SERVED
            if not name or name not in (GATE_PROOF_NAME, ModelGateTls.vpn_name()):
                if list(early.values()).count(WAITING) >= EARLY_LIMIT:
                    link.close()
                    return
                early[task] = WAITING
                await opened.wait()
            await asyncio.get_running_loop().connect_accepted_socket(
                lambda: asyncio.StreamReaderProtocol(
                    asyncio.StreamReader(limit=HEAD_LIMIT), self.handle
                ),
                link,
                ssl=context,
                ssl_handshake_timeout=HEAD_TIMEOUT_S,
            )
        except asyncio.CancelledError:
            link.close()
            raise
        except OSError:  # Also a failed handshake and `TimeoutError`.
            link.close()

    @staticmethod
    async def asked_name(link: socket.socket) -> str:
        """Returns the name a client's first message asks for, and leaves the message unread.

        Empty when it asks for none or speaks no TLS; the handshake itself refuses that.

        Raises:
            OSError: The client is gone.
        """
        names: list[str] = []

        def note(_link: object, name: str | None, _context: ssl.SSLContext) -> int:
            names.append(name or "")
            return ssl.ALERT_DESCRIPTION_USER_CANCELLED

        reader = ssl.SSLContext(ssl.PROTOCOL_TLS_SERVER)
        reader.sni_callback = note
        while True:
            with contextlib.suppress(BlockingIOError):
                hello = link.recv(HELLO_LIMIT, socket.MSG_PEEK)
                if not hello:
                    raise ConnectionResetError
                coming = ssl.MemoryBIO()
                coming.write(hello)
                try:
                    reader.wrap_bio(coming, ssl.MemoryBIO(), server_side=True).do_handshake()
                except ssl.SSLWantReadError:
                    pass  # The rest of the message is still on its way.
                except ssl.SSLError:
                    return names[0] if names else ""
            await asyncio.sleep(HELLO_LOOK_S)

    async def end_clients(self) -> None:
        """Waits for the open answers, at most `STOP_S`, and cuts those that go on."""
        loop = asyncio.get_running_loop()
        until = loop.time() + STOP_S
        while self.clients and loop.time() < until:
            await asyncio.sleep(STOP_LOOK_S)
        for writer in self.clients:
            # Not `close`: that waits for a client that may have stopped reading.
            writer.transport.abort()

    @classmethod
    async def run(cls) -> None:
        """The door's process: serves on systemd's sockets until it is told to stop."""
        from dreamference.node.node_advertiser import NodeAdvertiser
        from dreamference.node.node_pairing import NodePairing

        if cls.open_here():  # beside the door: no request and no start waits for a node
            threading.Thread(target=NodePairing.check_older_pairings, daemon=True).start()
        door = asyncio.ensure_future(cls(NodeAdvertiser.model_port()).serve(cls.inherited()))
        loop = asyncio.get_running_loop()

        def stop() -> None:
            # A second signal must not cut short what the first one allows the open answers.
            loop.add_signal_handler(signal.SIGTERM, lambda: None)
            door.cancel()

        loop.add_signal_handler(signal.SIGTERM, stop)
        with contextlib.suppress(asyncio.CancelledError):
            await door


__all__ = ["GATE_PATHS", "GATE_PREFIXES", "WEB_PATHS", "WEB_PREFIXES", "WEB_SOCKET", "ClusterDoor"]

if __name__ == "__main__":
    asyncio.run(ClusterDoor.run())
