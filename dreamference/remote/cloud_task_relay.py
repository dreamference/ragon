"""The one way out of a cloud task's worker: its model calls, passed to the gate on loopback.

A task's container has no network. One socket is mounted into it, where this relay listens; the relay
runs outside the container and connects to the primary's gate. It passes a fixed list of requests by
exact method and path, one per connection, and builds the forwarded head itself, so a task can
neither reach another route of the gate nor hide a second request behind the first. Without it a
task would call the gate from the machine's own address, which the gate treats as a caller on the
node (it may create the first account).

A model call goes on with the task's own token (`model_gate_cloud`), which only this relay has: the
container holds no sign-in, and a call that brings a credential is refused. The node's info document
says "no accounts" here: `ragon` sends an account only to a primary that proves its certificate, and
nobody signs in through this relay.
"""

import contextlib
import json
import re
import socket
import threading
from collections.abc import Iterator
from http import HTTPStatus
from http.client import HTTPConnection, HTTPException
from typing import Final

from dreamference.remote.cloud_task_refused_call_error import RefusedCallError
from dreamference.vllm_server.model_gate_cloud import MODEL_CALLS

HEAD_LIMIT: Final[int] = 64 * 1024
BODY_LIMIT: Final[int] = 64 * 1024 * 1024
CHUNK: Final[int] = 64 * 1024
CONNECTIONS: Final[int] = 16
HEAD_TIMEOUT_S: Final[float] = 30.0
ANSWER_TIMEOUT_S: Final[float] = 1800.0
END: Final[bytes] = b"\r\n\r\n"
GET: Final[str] = "GET"
POST: Final[str] = "POST"
AUTHORIZATION: Final[str] = "authorization"
CONTENT_LENGTH: Final[str] = "content-length"
TRANSFER_ENCODING: Final[str] = "transfer-encoding"
# What `ragon` asks its node at a start, besides the model calls: public documents, no credential.
INFO_CALL: Final[tuple[str, str]] = (GET, "/ragon/v1/info")
INFO_LIMIT: Final[int] = 1024 * 1024
START_CALLS: Final[frozenset[tuple[str, str]]] = frozenset(
    {INFO_CALL, (GET, "/model_info"), (GET, "/get_model_info")}
)
ALLOWED: Final[frozenset[tuple[str, str]]] = MODEL_CALLS | START_CALLS
REQUEST_RE: Final[re.Pattern[str]] = re.compile(r"(GET|POST) (/[!-~]{0,2047}) HTTP/1\.1")
HEADER_RE: Final[re.Pattern[str]] = re.compile(r"([!#$%&'*+.^_`|~0-9A-Za-z-]+):[ \t]*([^\r\n\0]*)")
LENGTH_RE: Final[re.Pattern[str]] = re.compile(r"[0-9]{1,9}")
# Only what a model call needs goes on; the gate's own marks (`X-Ragon-*`) never do.
KEPT: Final[frozenset[str]] = frozenset(
    {"accept", "content-type", "content-encoding", "originator", "user-agent", CONTENT_LENGTH}
)


class ModelRelay:
    """Serves one task's container from a listening socket."""

    def __init__(self, listener: socket.socket, gate: tuple[str, int]) -> None:
        """Set up.

        Args:
            listener: The socket the task's container can reach.
            gate: The primary's gate, on this machine's loopback.
        """
        self.listener = listener
        self.gate = gate
        self.token: str | None = None
        self._free = threading.BoundedSemaphore(CONNECTIONS)
        self._lock = threading.Lock()
        self._open: set[socket.socket] = set()
        self._stopped = False
        self._thread = threading.Thread(target=self._accept, daemon=True)

    def start(self) -> None:
        """Serve until `stop`."""
        self._thread.start()

    def stop(self) -> None:
        """End every connection and take no more."""
        with self._lock:
            self._stopped = True
            left = [self.listener, *self._open]
        for one in left:
            with contextlib.suppress(OSError):
                one.shutdown(socket.SHUT_RDWR)
        self.listener.close()
        if self._thread.is_alive():
            self._thread.join(HEAD_TIMEOUT_S)

    @contextlib.contextmanager
    def _tracked(self, one: socket.socket) -> Iterator[None]:
        """Let `stop` end a connection while it is in use."""
        with self._lock:
            if self._stopped:
                raise OSError("the task has ended")
            self._open.add(one)
        try:
            yield
        finally:
            with self._lock:
                self._open.discard(one)

    def _accept(self) -> None:
        while True:
            self._free.acquire()
            try:
                client, _ = self.listener.accept()
            except OSError:
                self._free.release()
                return
            threading.Thread(target=self._serve, args=(client,), daemon=True).start()

    def _serve(self, client: socket.socket) -> None:
        try:
            with client, self._tracked(client):
                client.settimeout(HEAD_TIMEOUT_S)
                self._pass_on(client)
        except OSError:
            pass
        finally:
            self._free.release()

    def _pass_on(self, client: socket.socket) -> None:
        """Send the client's one request to the gate and its answer back, or refuse it."""
        try:
            raw, rest = self._head(client)
            head, length = self.forwarded(raw)
            if len(rest) > length:
                raise RefusedCallError("400 Bad Request")
            if tuple(raw.decode("latin-1").partition("?")[0].split(" ")[:2]) == INFO_CALL:
                client.sendall(self._info())
                return
        except RefusedCallError as error:
            self._refuse(client, str(error))
            return
        with (
            socket.create_connection(self.gate, HEAD_TIMEOUT_S) as gate,
            self._tracked(gate),
        ):
            gate.settimeout(ANSWER_TIMEOUT_S)
            gate.sendall(head + rest)
            self._copy(client, gate, length - len(rest))
            self._answer(gate, client)

    def _info(self) -> bytes:
        """The node's info document as the task sees it: without accounts."""
        asked = HTTPConnection(*self.gate[:2], timeout=HEAD_TIMEOUT_S)
        try:
            asked.connect()
            with self._tracked(asked.sock):
                asked.request(*INFO_CALL)
                answer = asked.getresponse()
                raw = answer.read(INFO_LIMIT + 1)
            document = json.loads(raw) if answer.status == HTTPStatus.OK else None
        except (HTTPException, ValueError) as error:
            raise RefusedCallError("502 Bad Gateway") from error
        finally:
            asked.close()
        if not isinstance(document, dict) or len(raw) > INFO_LIMIT:
            raise RefusedCallError("502 Bad Gateway")
        body = json.dumps({**document, "accounts": False}).encode()
        head = f"HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {len(body)}"
        return f"{head}\r\nConnection: close".encode() + END + body

    @staticmethod
    def _head(source: socket.socket) -> tuple[bytes, bytes]:
        """The head without its empty line, and what was read after it."""
        data = b""
        while END not in data:
            if len(data) > HEAD_LIMIT:
                raise RefusedCallError("431 Request Header Fields Too Large")
            chunk = source.recv(CHUNK)
            if not chunk:
                raise OSError("closed")
            data += chunk
        head, _, rest = data.partition(END)
        return head, rest

    @staticmethod
    def _copy(source: socket.socket, target: socket.socket, left: int) -> None:
        while left > 0:
            chunk = source.recv(min(CHUNK, left))
            if not chunk:
                raise OSError("closed")
            target.sendall(chunk)
            left -= len(chunk)

    def _answer(self, gate: socket.socket, client: socket.socket) -> None:
        """The gate's answer, marked as the connection's last."""
        head, rest = self._head(gate)
        lines = [
            line
            for line in head.split(b"\r\n")
            if line.partition(b":")[0].strip().lower() not in (b"connection", b"keep-alive")
        ]
        client.settimeout(ANSWER_TIMEOUT_S)
        client.sendall(b"\r\n".join([*lines, b"Connection: close"]) + END + rest)
        while chunk := gate.recv(CHUNK):
            client.sendall(chunk)

    @staticmethod
    def _refuse(client: socket.socket, status: str) -> None:
        client.sendall(
            f"HTTP/1.1 {status}\r\nContent-Length: 0\r\nConnection: close\r\n\r\n".encode()
        )

    def forwarded(self, raw: bytes) -> tuple[bytes, int]:
        """The head to send on and the length of the body that follows it.

        Raises:
            RefusedCallError: For a request that is not one of the task's calls.
        """
        first, *lines = raw.decode("latin-1").split("\r\n")
        request = REQUEST_RE.fullmatch(first)
        fields = [HEADER_RE.fullmatch(line) for line in lines]
        if request is None or None in fields:
            raise RefusedCallError("400 Bad Request")
        method, target = request.groups()
        if (method, target.partition("?")[0]) not in ALLOWED:
            raise RefusedCallError("403 Forbidden")
        headers = [(f[1].lower(), f[2].strip()) for f in fields if f is not None]
        names = [name for name, _ in headers]
        lengths = [value for name, value in headers if name == CONTENT_LENGTH]
        if TRANSFER_ENCODING in names or len(lengths) > 1:
            raise RefusedCallError("411 Length Required")
        if lengths and not LENGTH_RE.fullmatch(lengths[0]):
            raise RefusedCallError("400 Bad Request")
        length = int(lengths[0]) if lengths else 0
        if length > (BODY_LIMIT if method == POST else 0):
            raise RefusedCallError("413 Content Too Large")
        kept = [f"{name}: {value}" for name, value in headers if name in KEPT]
        kept += self._credential((method, target.partition("?")[0]), headers)
        host = f"host: {self.gate[0]}:{self.gate[1]}"
        head = "\r\n".join([first, host, *kept, "connection: close"])
        return head.encode("latin-1") + END, length

    def _credential(self, call: tuple[str, str], headers: list[tuple[str, str]]) -> list[str]:
        """The credential line of a model call; a public document is asked for without one."""
        if call not in MODEL_CALLS:
            return []
        if self.token is None:
            raise RefusedCallError("401 Unauthorized")
        if any(name in (AUTHORIZATION, "api-key") for name, _ in headers):
            raise RefusedCallError("401 Unauthorized")
        return [f"{AUTHORIZATION}: Bearer {self.token}"]
