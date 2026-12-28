"""Harness for the remote-sessions conformance tests T1-T12 (specs/DREAMFERENCE_RAGON_REMOTE_SESSIONS.md §10.1).

Two binaries decide whether a conformance test runs: `RAGON_CONFORM_CODEX` names an unmodified
`codex` built from the pinned tag, `RAGON_CONFORM_RAGON` names the `ragon` built from main. A test
that needs one calls `binary(name)` and is skipped when the variable is unset, so Linux CI without
the cached build stays green and the box run sets both. Every process runs in a temporary
`CODEX_HOME` and a temporary home, on loopback, and never touches the node's model server.
"""

import asyncio
import contextlib
import json
import os
import re
import socket
import subprocess
import sys
import tempfile
import threading
import time
from pathlib import Path

import pytest

NOISE = re.compile(r"^(WARNING: proceeding|Using Ragon node|Note: node )")


def optional_binary(name: str) -> str | None:
    """The binary for `codex` or `ragon` when its variable names a file, else None."""
    path = os.environ.get(f"RAGON_CONFORM_{name.upper()}", "")
    return path if path and Path(path).is_file() else None


def binary(name: str) -> str:
    """The binary for `codex` or `ragon`, or a skip (failure under RAGON_REQUIRE_CONFORM=1)."""
    found = optional_binary(name)
    if found is None:
        message = f"RAGON_CONFORM_{name.upper()} names no binary"
        if name.lower() == "ragon" and os.environ.get("RAGON_REQUIRE_CONFORM") == "1":
            pytest.fail(message)
        pytest.skip(message)
    return found


def server_binary() -> str:
    """`RAGON_CONFORM_CODEX` when set, else `RAGON_CONFORM_RAGON`."""
    return optional_binary("codex") or binary("ragon")


KEPT = ("PATH", "LANG", "TZ", "SYSTEMROOT")


def environment(home: Path, model_port: int | None = None) -> dict:
    """A process environment that sees only `home`.

    `model_port`: the ragon launcher puts the app-server's model provider at the node's model server,
    not at the config's `model_provider` (specs/DREAMFERENCE_RAGON_NODE.md §6.1). Tier 1 of that
    order, `DREAMFERENCE_VLLM_HOST`, names the mock model as the node's model server; Codex ignores it.
    """
    # SYSTEMROOT: Windows opens no socket without it.
    keep = {k: v for k, v in os.environ.items() if k in KEPT}
    (home / "codex").mkdir(parents=True, exist_ok=True)
    env = {**keep, "HOME": str(home), "CODEX_HOME": str(home / "codex"), "RUST_LOG": "off"}
    if model_port is not None:
        env["DREAMFERENCE_VLLM_HOST"] = f"127.0.0.1:{model_port}"
    return env


def run(
    path: str,
    args: list[str],
    home: Path,
    timeout: int = 20,
    model_port: int | None = None,
) -> tuple[int, str]:
    """Runs `path args` and returns (exit code, normalized stderr+stdout).

    The launcher's node notices are dropped: they name this machine and are not part of the answer.
    """
    done = subprocess.run(
        [path, *args],
        env=environment(home, model_port),
        stdin=subprocess.DEVNULL,
        stdout=subprocess.PIPE,
        stderr=subprocess.STDOUT,
        timeout=timeout,
        text=True,
        check=False,
    )
    lines = [line for line in done.stdout.splitlines() if not NOISE.match(line)]
    # Ragon prints its own notices first (trust hint, memories line); a refusal starts at "error".
    for index, line in enumerate(lines):
        if re.match(r"^error\b", line, re.I):
            lines = lines[index:]
            break
    return done.returncode, "\n".join(lines).strip()


def free_port() -> int:
    with socket.socket() as probe:
        probe.bind(("127.0.0.1", 0))
        return probe.getsockname()[1]


def short_socket_dir() -> Path:
    """A private folder with a short path for a unix socket, whatever TMPDIR is (#3451, #5115)."""
    base = "/tmp" if os.name == "posix" and Path("/tmp").is_dir() else None
    return Path(tempfile.mkdtemp(prefix="rc-", dir=base))


@contextlib.contextmanager
def app_server(
    path: str,
    home: Path,
    *args: str,
    wait_for=None,
    timeout: float = 15,
    prefix: tuple = (),
    model_port: int | None = None,
):
    """A running `app-server` with `args`; `wait_for()` returns true once it listens."""
    log = tempfile.TemporaryFile()  # noqa: SIM115 (closed in the finally below)
    proc = subprocess.Popen(
        [*prefix, path, "app-server", *args],
        env=environment(home, model_port),
        stdin=subprocess.DEVNULL,
        stdout=log,
        stderr=subprocess.STDOUT,
    )
    try:
        deadline = time.monotonic() + timeout
        while not wait_for():
            if proc.poll() is not None or time.monotonic() > deadline:
                log.seek(0)
                tail = log.read()[-400:].decode("utf-8", "replace")
                raise AssertionError(f"app-server did not come up (exit {proc.poll()}): {tail}")
            time.sleep(0.05)
        yield proc
    finally:
        log.close()
        proc.terminate()
        try:
            proc.wait(10)
        except subprocess.TimeoutExpired:
            proc.kill()
            proc.wait()


async def http(port: int, request: bytes) -> bytes:
    """Sends one request to loopback and reads the answer head (a listener may keep the line open)."""
    reader, writer = await asyncio.open_connection("127.0.0.1", port)
    writer.write(request)
    await writer.drain()
    try:
        return await asyncio.wait_for(reader.readuntil(b"\r\n\r\n"), 3)
    except (TimeoutError, asyncio.IncompleteReadError):
        return b""
    finally:
        writer.close()


def status_line(answer: bytes) -> str:
    return answer.split(b"\r\n", 1)[0].decode("latin-1") if answer else "(no answer)"


def python() -> str:
    return sys.executable


# -- a mock model and a JSON-RPC client over WebSocket (spec §10.1) ---------------------------------


class MockModel:
    """A small Responses server: every turn answers the same text, no GPU, no network beyond loopback.

    Serves `POST /v1/responses` as a server-sent-event stream of one assistant message and counts
    the requests it saw. Point a Codex at it with `provider_config(port)`.

    Only that POST is a turn. Any other GET is a probe: it is answered and not counted. Everything
    else (another method, a GET on the Responses route, a POST elsewhere) could change something on
    a real model server, so it is kept in `unexpected` and `stop` fails the test.
    """

    def __init__(self, text: str = "pong", items: list | None = None):
        """`items`: per request, a list of output items (a function call, say); then `text`."""
        self.text = text
        self.items = items or []
        self.requests: list[bytes] = []
        self.unexpected: list[str] = []
        self.connections = 0
        self.heads: list[bytes] = []  # the HTTP head of each entry of `requests`
        self.server = None
        self.port = 0

    async def start(self):
        """Serves from its own thread and loop.

        `app_server` waits with a blocking sleep on the caller's loop while the launcher probes this
        server, so it cannot share that loop.
        """
        ready = threading.Event()

        def run():
            self.loop = asyncio.new_event_loop()
            asyncio.set_event_loop(self.loop)
            self.server = self.loop.run_until_complete(
                asyncio.start_server(self._serve, "127.0.0.1", 0)
            )
            self.port = self.server.sockets[0].getsockname()[1]
            ready.set()
            self.loop.run_forever()

        self.thread = threading.Thread(target=run, daemon=True)
        self.thread.start()
        await asyncio.get_running_loop().run_in_executor(None, ready.wait)
        return self

    async def stop(self):
        async def close():
            self.server.close()
            await self.server.wait_closed()

        asyncio.run_coroutine_threadsafe(close(), self.loop).result(10)
        self.loop.call_soon_threadsafe(self.loop.stop)
        self.thread.join(10)
        self.loop.close()
        assert not self.unexpected, f"requests a model server should not get: {self.unexpected}"

    @staticmethod
    async def _answer_listing(writer):
        body = json.dumps(
            {"object": "list", "data": [{"id": "mock", "object": "model", "max_model_len": 32768}]}
        ).encode()
        writer.write(
            b"HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: "
            + str(len(body)).encode()
            + b"\r\nConnection: close\r\n\r\n"
            + body
        )
        await writer.drain()

    async def _serve(self, reader, writer):
        self.connections += 1
        try:
            head = await reader.readuntil(b"\r\n\r\n")
            request = head.split(b"\r\n", 1)[0].decode("latin-1")
            method, _, target = request.partition(" ")
            path = target.split(" ")[0].split("?")[0]
            responses = path == "/v1/responses" or path.startswith("/v1/responses/")
            is_turn = method == "POST" and path == "/v1/responses"
            if not is_turn and (method != "GET" or responses):
                self.unexpected.append(request)
            if head.startswith(b"GET /v1/models"):
                # The ragon launcher asks the node's model server which model it serves, then starts.
                await self._answer_listing(writer)
                return
            if not is_turn:
                # The built ragon probes the node's model server (`/model_info`, `/metrics`, ...):
                # not a turn, so it must not use up a scripted item or count as a request.
                writer.write(
                    b"HTTP/1.1 404 Not Found\r\nContent-Length: 0\r\nConnection: close\r\n\r\n"
                )
                await writer.drain()
                return
            length = 0
            for line in head.split(b"\r\n"):
                if line.lower().startswith(b"content-length:"):
                    length = int(line.split(b":", 1)[1])
            self.requests.append(await reader.readexactly(length))
            self.heads.append(head)
            turn = len(self.requests) - 1
            output = (
                self.items[turn]
                if turn < len(self.items)
                else [
                    {
                        "type": "message",
                        "role": "assistant",
                        "id": f"msg_{turn}",
                        "content": [{"type": "output_text", "text": self.text}],
                    }
                ]
            )
            events = [
                ("response.created", {"response": {"id": f"resp_{turn}"}}),
                *[("response.output_item.done", {"item": item}) for item in output],
                (
                    "response.completed",
                    {
                        "response": {
                            "id": f"resp_{turn}",
                            "usage": {
                                "input_tokens": 1,
                                "input_tokens_details": None,
                                "output_tokens": 1,
                                "output_tokens_details": None,
                                "total_tokens": 2,
                            },
                        }
                    },
                ),
            ]
            body = "".join(
                f"event: {name}\ndata: {json.dumps({'type': name, **data})}\n\n"
                for name, data in events
            ).encode()
            writer.write(
                b"HTTP/1.1 200 OK\r\nContent-Type: text/event-stream\r\nContent-Length: "
                + str(len(body)).encode()
                + b"\r\nConnection: close\r\n\r\n"
                + body
            )
            await writer.drain()
        except (asyncio.IncompleteReadError, ConnectionError):
            pass
        finally:
            writer.close()


def write_config(home: Path, model_port: int) -> None:
    """A `config.toml` in `home/codex` that sends every turn to the mock model."""
    (home / "codex").mkdir(parents=True, exist_ok=True)
    (home / "codex" / "config.toml").write_text(
        'model = "mock"\nmodel_provider = "mock"\napproval_policy = "never"\n'
        'sandbox_mode = "read-only"\n\n[model_providers.mock]\nname = "mock"\n'
        f'base_url = "http://127.0.0.1:{model_port}/v1"\nwire_api = "responses"\n'
        "requires_openai_auth = false\nsupports_websockets = false\n"
        "request_max_retries = 0\nstream_max_retries = 0\n"
        # ragon's background memory agent would take a scripted item and add a request.
        "\n[features]\nmemories = false\n",
        encoding="utf-8",
    )


class Rpc:
    """A JSON-RPC client on one WebSocket attach. Everything sent and received goes to `log`."""

    def __init__(self, reader, writer):
        self.reader, self.writer = reader, writer
        self.next_id = 1
        self.log: list[tuple[str, dict]] = []
        self.pending: list[dict] = []

    @classmethod
    async def attach(cls, port: int, token: str | None):
        reader, writer = await asyncio.open_connection("127.0.0.1", port)
        return await cls._upgrade(reader, writer, f"127.0.0.1:{port}", token)

    @classmethod
    async def attach_unix(cls, path: Path):
        """Attach through a local daemon's native Unix control socket."""
        reader, writer = await asyncio.open_unix_connection(path)
        return await cls._upgrade(reader, writer, "localhost", None)

    @classmethod
    async def _upgrade(cls, reader, writer, host, token):
        auth = f"Authorization: Bearer {token}\r\n" if token else ""
        writer.write(
            (
                f"GET / HTTP/1.1\r\nHost: {host}\r\nConnection: Upgrade\r\nUpgrade: websocket\r\n"
                f"Sec-WebSocket-Version: 13\r\nSec-WebSocket-Key: dGhlIHNhbXBsZSBub25jZQ==\r\n{auth}\r\n"
            ).encode()
        )
        await writer.drain()
        head = await asyncio.wait_for(reader.readuntil(b"\r\n\r\n"), 10)
        if b" 101 " not in head.split(b"\r\n", 1)[0]:
            writer.close()
            raise ConnectionError(head.split(b"\r\n", 1)[0].decode("latin-1"))
        return cls(reader, writer)

    async def send(self, message: dict) -> None:
        from test_model_gate_session_ws import TEXT, frame

        self.log.append(("out", message))
        self.writer.write(frame(TEXT, json.dumps(message).encode(), masked=True))
        await self.writer.drain()

    async def read(self, timeout: float = 20) -> dict | None:
        """The next JSON-RPC message, or None when the peer closed."""
        from test_model_gate_session_ws import CLOSE, PING, TEXT, frame, read_frame

        while True:
            opcode, payload = await asyncio.wait_for(read_frame(self.reader), timeout)
            if opcode == CLOSE:
                return None
            if opcode == PING:
                self.writer.write(frame(0xA, payload, masked=True))
                continue
            if opcode == TEXT:
                message = json.loads(payload)
                self.log.append(("in", message))
                return message

    async def call(self, method: str, params: dict | None = None, timeout: float = 30) -> dict:
        """Sends a request and returns its response; notifications on the way stay in `log`."""
        ident = self.next_id
        self.next_id += 1
        await self.send(
            {"id": ident, "method": method, **({"params": params} if params is not None else {})}
        )
        while True:
            message = await self.read(timeout)
            if message is None:
                raise ConnectionError(f"closed while waiting for {method}")
            if message.get("id") == ident and "method" not in message:
                return message

    async def until(self, method: str, timeout: float = 30) -> dict:
        """Reads until the notification `method` arrives; returns it."""
        while True:
            message = await self.read(timeout)
            if message is None:
                raise ConnectionError(f"closed while waiting for {method}")
            if message.get("method") == method:
                return message

    async def initialize(self, *, experimental_api: bool | None = None) -> dict:
        reply = await self.call(
            "initialize",
            {
                "clientInfo": {"name": "conform", "title": None, "version": "0"},
                "capabilities": (
                    None if experimental_api is None else {"experimentalApi": experimental_api}
                ),
            },
        )
        await self.send({"method": "initialized"})
        return reply

    async def close(self) -> None:
        self.writer.close()
        with contextlib.suppress(Exception):
            await self.writer.wait_closed()


ID_KEYS = {"id", "threadId", "turnId", "itemId", "sessionId", "conversationId", "requestId"}


def normalize(value, home: str = ""):
    """Ids, timestamps and paths made equal: what remains must match between two runs (§10.1)."""
    if isinstance(value, dict):
        return {
            k: (
                "<id>"
                if k in ID_KEYS
                else "<time>"
                if re.search(r"(At|Ms|Time|time)$", k)
                else normalize(v, home)
            )
            for k, v in value.items()
            if k not in ("userAgent", "codexHome", "cliVersion", "version")
        }
    if isinstance(value, (list, tuple)):
        return [normalize(v, home) for v in value]
    if isinstance(value, str):
        text = value.replace(home, "<home>") if home else value
        text = re.sub(r"rollout-[0-9T:.-]+-[0-9a-f-]{36}", "rollout-<x>", text)
        text = re.sub(r"\d{4}-\d\d-\d\dT[\d:.]+Z", "<time>", text)
        text = re.sub(
            r"[0-9a-f]{8}-[0-9a-f]{4}-[0-9a-f]{4}-[0-9a-f]{4}-[0-9a-f]{12}", "<uuid>", text
        )
        return re.sub(r"/tmp/[^\s\"']+|/home/[^\s\"']+", "<path>", text)
    return value


async def session_script(rpc: "Rpc", cwd: str) -> list:
    """The T4/T5 script: start, turn, list, read, resume, fork, archive, unarchive. Returns the transcript.

    The transcript is the normalized (method, response) pairs in order, then the methods of the
    notifications seen, in order, then the statuses `thread/status/changed` gave each thread.
    """
    steps = []
    await rpc.initialize()
    started = await rpc.call("thread/start", {"cwd": cwd})
    thread = started["result"]["thread"]["id"]
    steps.append(("thread/start", started))
    turn = await rpc.call(
        "turn/start",
        {"threadId": thread, "input": [{"type": "text", "text": "hi", "text_elements": []}]},
    )
    steps.append(("turn/start", turn))
    await rpc.until("turn/completed")
    for method, params in (
        ("thread/list", {}),
        ("thread/read", {"threadId": thread, "includeTurns": True}),
        ("thread/resume", {"threadId": thread}),
        ("thread/fork", {"threadId": thread}),
        ("thread/archive", {"threadId": thread}),
        ("thread/unarchive", {"threadId": thread}),
        ("thread/list", {}),
        ("no/such/method", {}),
    ):
        steps.append((method, await rpc.call(method, params)))
    notes = [m["method"] for d, m in rpc.log if d == "in" and "method" in m and "id" not in m]
    named = {
        reply["result"]["thread"]["id"]: method
        for method, reply in steps
        if method in ("thread/start", "thread/fork")
    }
    statuses: dict[str, list] = {}
    for direction, message in rpc.log:
        if direction == "in" and message.get("method") == "thread/status/changed":
            params = message["params"]
            of_thread = statuses.setdefault(named.get(params["threadId"], "another thread"), [])
            # Two runs of one server differ in how often it repeats a status, not in the statuses.
            if not of_thread or of_thread[-1] != params["status"]:
                of_thread.append(params["status"])
    return [steps, notes, statuses]


def first_difference(a, b, path: str = "") -> str | None:
    """The path and the two values where `a` and `b` first differ, or None when equal."""
    if type(a) is not type(b):
        return f"{path}: {a!r:.120} != {b!r:.120}"
    found = None
    if isinstance(a, dict):
        pairs = [(k, a.get(k), b.get(k)) for k in sorted(set(a) | set(b))]
        missing = sorted(set(a) ^ set(b))
        found = f"{path}/{missing[0]}: only on one side" if missing else None
    elif isinstance(a, list):
        pairs = [(i, x, y) for i, (x, y) in enumerate(zip(a, b, strict=False))]
        found = f"{path}: length {len(a)} != {len(b)}" if len(a) != len(b) else None
    else:
        return None if a == b else f"{path}: {a!r:.120} != {b!r:.120}"
    for key, x, y in pairs:
        inner = first_difference(x, y, f"{path}/{key}" if isinstance(a, dict) else f"{path}[{key}]")
        if inner:
            return inner
    return found
