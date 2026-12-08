"""The sidecar conformance suite's support code (NODE_SIDECARS SC11, requirements C1 to C5).

A platform adapter says how to reach a node's sidecars; the cases in
`tests/data/sidecar_conformance/cases.json` (recorded requests and the shape of the answers)
and the checks in `test_sidecar_conformance.py` run unchanged against every adapter.

* `StandInPlatform` is a node simulated in-process: one loopback HTTP server per sidecar, a
  registry of memory caps per platform, a consent prompt, a node status. It runs anywhere.
* `LivePlatform` points the same cases at a real node's loopback ports (a Windows or macOS box,
  or a Linux node), enabled by `RAGON_SIDECAR_LIVE=<platform name>`; the box rows SC13 and SC14
  run it on each new platform.

Support code only: pytest collects `test_sidecar_conformance.py`.
"""

from __future__ import annotations

import json
import socket
import threading
import urllib.error
import urllib.request
from http.server import BaseHTTPRequestHandler, ThreadingHTTPServer
from pathlib import Path
from typing import Any, ClassVar

DATA = Path(__file__).parent / "data" / "sidecar_conformance" / "cases.json"
LOOPBACK = "127.0.0.1"
SIDECARS = ("search", "image", "speech", "forge")
IMAGE_TOKEN = "conformance"
_TYPES = {"str": str, "int": int, "float": (int, float), "bool": bool, "list": list, "dict": dict}


def load() -> dict[str, Any]:
    """Reads the recorded cases and the registry's caps."""
    return json.loads(DATA.read_text(encoding="utf-8"))


def _list_shape_errors(value: Any, shape: list[Any], where: str) -> list[str]:
    """Compares an answer that must be a non-empty list with the recorded one-element shape."""
    if not isinstance(value, list):
        return [f"{where}: expected a list, got {type(value).__name__}"]
    if not value:
        return [f"{where}: empty list"]
    return [
        e for i, item in enumerate(value) for e in shape_errors(item, shape[0], f"{where}[{i}]")
    ]


def shape_errors(value: Any, shape: Any, where: str = "$") -> list[str]:
    """Compares an answer's shape with the recorded one (keys and types, never values).

    Args:
        value (Any): The decoded JSON answer.
        shape (Any): A dict of key to shape, a one-element list (a non-empty list of that shape),
            or a type name.
        where (str): The path, for messages.

    Returns:
        list[str]: What differs; empty when the shape matches. Extra keys are allowed.
    """
    if isinstance(shape, dict):
        if not isinstance(value, dict):
            return [f"{where}: expected an object, got {type(value).__name__}"]
        errors: list[str] = []
        for key, sub in shape.items():
            if key not in value:
                errors.append(f"{where}.{key}: missing")
            else:
                errors += shape_errors(value[key], sub, f"{where}.{key}")
        return errors
    if isinstance(shape, list):
        return _list_shape_errors(value, shape, where)
    expected = _TYPES[shape]
    if isinstance(value, bool) and shape != "bool":
        return [f"{where}: expected {shape}, got bool"]
    return (
        []
        if isinstance(value, expected)
        else [f"{where}: expected {shape}, got {type(value).__name__}"]
    )


def request(base: str, case: dict[str, Any]) -> tuple[int, Any]:
    """Sends one recorded request.

    Returns:
        tuple[int, Any]: The status and the decoded JSON body.
    """
    data = None
    headers = dict(case.get("headers", {}))
    if "body" in case:
        data = json.dumps(case["body"]).encode()
        headers["Content-Type"] = "application/json"
    elif "raw_body" in case:
        data = case["raw_body"].encode()
    req = urllib.request.Request(
        base + case["path"], data=data, headers=headers, method=case["method"]
    )
    try:
        with urllib.request.urlopen(req, timeout=5) as resp:
            return resp.status, json.loads(resp.read())
    except urllib.error.HTTPError as err:
        return err.code, json.loads(err.read() or b"{}")


def listening_here() -> list[tuple[str, int]]:
    """Lists the TCP sockets this process listens on (Linux `/proc`).

    Returns:
        list[tuple[str, int]]: Address and port of each listening socket.
    """
    inodes = set()
    for fd in Path("/proc/self/fd").iterdir():
        try:
            target = str(fd.readlink())
        except OSError:
            continue
        if target.startswith("socket:["):
            inodes.add(target[8:-1])
    found = []
    for table, width in (("/proc/net/tcp", 8), ("/proc/net/tcp6", 32)):
        try:
            rows = Path(table).read_text().splitlines()[1:]
        except OSError:
            continue
        for row in rows:
            fields = row.split()
            if fields[3] != "0A" or fields[9] not in inodes:
                continue
            host, port = fields[1].split(":")
            raw = bytes.fromhex(host)
            addr = (
                socket.inet_ntop(socket.AF_INET, raw[::-1])
                if width == 8
                else socket.inet_ntop(
                    socket.AF_INET6, b"".join(raw[i : i + 4][::-1] for i in range(0, 16, 4))
                )
            )
            found.append((addr, int(port, 16)))
    return found


def non_loopback(
    sockets: list[tuple[str, int]], declared: set[int] = frozenset()
) -> list[tuple[str, int]]:
    """Returns the listening sockets C2 forbids: any address but loopback, bar declared ports."""
    return [(a, p) for a, p in sockets if a not in (LOOPBACK, "::1") and p not in declared]


class _Handler(BaseHTTPRequestHandler):
    """Answers like the Linux sidecar named by `server.kind`, in the recorded shapes."""

    def _reply(self, status: int, body: Any) -> None:
        raw = json.dumps(body).encode()
        self.send_response(status)
        self.send_header("Content-Type", "application/json")
        self.send_header("Content-Length", str(len(raw)))
        self.end_headers()
        self.wfile.write(raw)

    def _body(self) -> Any:
        raw = self.rfile.read(int(self.headers.get("Content-Length", 0)))
        try:
            return json.loads(raw or b"{}")
        except ValueError:
            return {}

    def do_GET(self) -> None:
        kind = self.server.kind  # type: ignore[attr-defined]
        if kind == "search" and self.path.startswith("/search"):
            self._reply(
                200,
                {
                    "query": "conformance",
                    "results": [{"url": "https://example.test/", "title": "t", "content": "c"}],
                },
            )
        elif kind == "image" and self.path == "/health":
            self._reply(200, {"status": "ok"})
        elif kind == "forge" and self.path == "/api/v1/version":
            self._reply(200, {"version": "0.0-conformance"})
        else:
            self._reply(404, {"error": "not found"})

    def do_POST(self) -> None:
        kind = self.server.kind  # type: ignore[attr-defined]
        body = self._body()
        if kind == "image" and self.path == "/search":
            if self.headers.get("X-Ragon-Image-Token") != IMAGE_TOKEN:
                self._reply(403, {"error": "bad token"})
            elif not body.get("queries"):
                self._reply(400, {"error": "queries required"})
            else:
                self._reply(
                    200,
                    {
                        "response": "![a](/images/0123456789abcdef.jpg)",
                        "instructions": "include the lines",
                    },
                )
        elif kind == "speech" and self.path == "/v1/audio/transcriptions":
            self._reply(200, {"text": "conformance clip"})
        else:
            self._reply(404, {"error": "not found"})

    def log_message(self, fmt: str, *args: object) -> None:
        """Silences the access log."""


class StandInPlatform:
    """A node simulated in-process (loopback servers, caps, consent, status)."""

    name = "stand-in"
    # Models downloaded on first use, per sidecar (C5).
    MODELS: ClassVar[dict[str, str]] = {"image": "image-embedder", "speech": "speech-model"}

    def __init__(self, bind: str = LOOPBACK) -> None:
        self.data = load()
        self.bind = bind
        self.servers: dict[str, ThreadingHTTPServer] = {}
        self.broken: set[str] = set()
        self.downloads: list[str] = []
        self.prompts: list[str] = []
        self.models: set[str] = set()
        self.consent = True

    def start(self) -> None:
        """Starts every sidecar that is not broken, on an ephemeral loopback port."""
        for name in SIDECARS:
            if name in self.broken:
                continue
            server = ThreadingHTTPServer((self.bind, 0), _Handler)
            server.kind = name  # type: ignore[attr-defined]
            threading.Thread(target=server.serve_forever, daemon=True).start()
            self.servers[name] = server

    def stop(self) -> None:
        """Stops every sidecar."""
        for server in self.servers.values():
            server.shutdown()
            server.server_close()
        self.servers.clear()

    def base(self, sidecar: str) -> str | None:
        """The sidecar's base URL, or None when it is not running."""
        server = self.servers.get(sidecar)
        return f"http://{LOOPBACK}:{server.server_address[1]}" if server else None

    def listening(self) -> list[tuple[str, int]]:
        """The sockets the node's sidecars listen on."""
        return [
            s
            for s in listening_here()
            if s[1] in {srv.server_address[1] for srv in self.servers.values()}
        ]

    # C3: the caps come from the registry's platform entry.
    def caps(self, platform: str) -> dict[str, int]:
        """The memory caps (MiB) written in the registry's platform entry."""
        return dict(self.data["registry"][platform])

    @staticmethod
    def engine_budget(total_mib: int, caps: dict[str, int]) -> int:
        """The engine's budget at `server start`: the total less the sidecars' caps."""
        return total_mib - sum(caps.values())

    # C4: a failed sidecar leaves the node ready.
    def status(self) -> dict[str, Any]:
        """`ragon node status`: the node's readiness and a state line per sidecar."""
        lines = {n: ("running" if n in self.servers else "failed: not started") for n in SIDECARS}
        return {"ready": True, "sidecars": lines}

    def feature(self, sidecar: str) -> str:
        """What the feature that needs `sidecar` answers."""
        if self.base(sidecar) is not None:
            return "ok"
        return f"not available on this node: the {sidecar} sidecar is not running"

    # C5: models download on first use, after consent.
    def first_use(self, sidecar: str) -> str:
        """Uses the sidecar, downloading its model first when absent and consent is given."""
        model = self.MODELS.get(sidecar)
        if model is None or model in self.models:
            return "ok"
        self.prompts.append(model)
        if not self.consent:
            return "declined"
        self.downloads.append(model)
        self.models.add(model)
        return "ok"

    def pull_sidecars(self) -> None:
        """`ragon model pull --sidecars`: fetches every sidecar model ahead, without a prompt."""
        for model in self.MODELS.values():
            if model not in self.models:
                self.downloads.append(model)
                self.models.add(model)


class LivePlatform:
    """A real node's sidecars on their real loopback ports (`RAGON_SIDECAR_LIVE=<platform>`)."""

    def __init__(self, name: str) -> None:
        self.name = name
        self.data = load()

    def base(self, sidecar: str) -> str:
        """The sidecar's base URL on its recorded port."""
        return f"http://{LOOPBACK}:{self.data['sidecars'][sidecar]['port']}"

    def listening(self) -> list[tuple[str, int]]:
        """Every listening TCP socket on the box (needs psutil)."""
        import psutil

        return [
            (c.laddr.ip, c.laddr.port)
            for c in psutil.net_connections(kind="tcp")
            if c.status == psutil.CONN_LISTEN
        ]
