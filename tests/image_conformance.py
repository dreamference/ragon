"""Image search conformance (NODE_SIDECARS SC11, C1): the support code.

The cases in `tests/data/sidecar_conformance/image_search.json` were recorded once from the Linux
sidecar (`dreamference/chat/image_search_service.py`) and run unchanged against any image search
service; `test_sidecar_conformance_image.py` holds the checks. A target is one of:

* ``reference`` (always): the Linux service, started by this harness as a process on a loopback
  port (``python tests/image_conformance.py serve-reference <port>``), with stand-ins for its
  upstreams: SearXNG (which also serves the thumbnails and "full" images) and the SigLIP
  embedder's `/embeddings`.
* ``command`` (`RAGON_IMAGE_SERVICE_CMD`, a JSON argv with ``{port}``): another implementation,
  for instance the native Windows service, started the same way. It is configured as the Linux
  service is, by environment: `RAGON_SEARXNG_URL`, `RAGON_SIGLIP_URL`, `RAGON_DATA_DIR`,
  `RAGON_IMAGE_SECRET`, plus `RAGON_IMAGE_PORT` (the port, also given as ``{port}``).
* ``endpoint`` (`RAGON_IMAGE_ENDPOINT=http://127.0.0.1:<port>` and `RAGON_IMAGE_SECRET`): a
  service already running on a node (Linux, Windows, macOS). Only the `http` cases and the `live`
  properties run: its upstreams are the node's own.

Support code only: pytest collects `test_sidecar_conformance_image.py`.
"""

from __future__ import annotations

import base64
import hashlib
import json
import os
import re
import socket
import socketserver
import struct
import subprocess
import sys
import tempfile
import threading
import time
import zlib
from collections.abc import Callable
from http.client import HTTPConnection
from http.server import BaseHTTPRequestHandler, ThreadingHTTPServer
from pathlib import Path
from typing import Any
from urllib.parse import parse_qs, urlsplit

import sidecar_conformance as sc

DATA = Path(__file__).parent / "data" / "sidecar_conformance" / "image_search.json"
REPO = Path(__file__).resolve().parent.parent
TEST_SECRET = "image-conformance"
SERVICE_CMD_ENV = "RAGON_IMAGE_SERVICE_CMD"
ENDPOINT_ENV = "RAGON_IMAGE_ENDPOINT"
SECRET_ENV = "RAGON_IMAGE_SECRET"
START_TIMEOUT_S = 30.0
SEARCH_TIMEOUT_S = 120.0
EMBEDDING_DIM = 8
_MARKDOWN_LINE = re.compile(
    r"!\[([^\[\]()<>\\\x00-\x1f\x7f]{1,120})\]\(/images/([0-9a-f]{16})\.jpg\)"
)


def load() -> dict[str, Any]:
    """Reads the recorded image search cases."""
    return json.loads(DATA.read_text(encoding="utf-8"))


def png(seed: int) -> bytes:
    """A small valid PNG, different for each seed (a thumbnail the service's sniffing accepts)."""
    width = height = 4
    shade = bytes(((seed * 37) % 256, (seed * 91) % 256, (seed * 13) % 256))
    raw = b"".join(b"\x00" + shade * width for _ in range(height))

    def chunk(kind: bytes, body: bytes) -> bytes:
        return (
            struct.pack(">I", len(body)) + kind + body + struct.pack(">I", zlib.crc32(kind + body))
        )

    header = struct.pack(">IIBBBBB", width, height, 8, 2, 0, 0, 0)
    return (
        b"\x89PNG\r\n\x1a\n"
        + chunk(b"IHDR", header)
        + chunk(b"IDAT", zlib.compress(raw))
        + chunk(b"IEND", b"")
    )


def free_port() -> int:
    """A loopback port nobody listens on right now."""
    with socket.socket() as probe:
        probe.bind((sc.LOOPBACK, 0))
        return probe.getsockname()[1]


def request(base: str, case: dict[str, Any], headers: dict[str, str], timeout: float = 10.0):
    """Sends one case to a loopback base; returns (status, content type, raw body)."""
    dest = urlsplit(base)
    if dest.scheme != "http" or dest.hostname != sc.LOOPBACK:
        raise ValueError("the image search service must be on loopback")
    data = None
    headers = dict(headers)
    if "body" in case:
        data = json.dumps(case["body"]).encode()
        headers["Content-Type"] = "application/json"
    elif "raw_body" in case:
        data = case["raw_body"].encode()
    headers.update(case.get("headers", {}))
    client = HTTPConnection(dest.hostname, dest.port, timeout=timeout)
    try:
        client.request(case["method"], case["path"], body=data, headers=headers)
        response = client.getresponse()
        body = response.read(sc.MAX_BODY * 16 + 1)
        if len(body) > sc.MAX_BODY * 16:
            raise ValueError("image search response exceeds the byte limit")
        return response.status, response.getheader("Content-Type", ""), body
    finally:
        client.close()


def request_json(base: str, case: dict[str, Any], headers: dict[str, str], timeout: float = 10.0):
    """Sends one case; returns (status, decoded JSON)."""
    status, _, body = request(base, case, headers, timeout)
    return status, json.loads(body or b"{}")


def auth_headers(case: dict[str, Any], token: str, header: str) -> dict[str, str]:
    """The token header a case asks for: the configured one, a wrong one, or none."""
    if case.get("auth", "none") == "none":
        return {}
    (value,) = sc.image_headers(case, token).values()
    return {header: value}


# -- the upstream stand-ins ------------------------------------------------------------------


class Upstreams:
    """SearXNG and the SigLIP embedder as the Linux service sees them, scripted per case.

    One loopback server plays SearXNG (`/search`), the thumbnails and full images it points at
    (any other path), and a redirect (`/redirect?to=`); a second plays the embedder
    (`POST /embeddings`). Every request is logged with its Host header, path and headers.
    """

    def __init__(self) -> None:
        self.lock = threading.Lock()
        self.results: list[dict[str, Any]] = []
        self.searxng_fails = False
        self.embedder_fails = False
        self.searxng_log: list[dict[str, Any]] = []
        self.fetch_log: list[dict[str, Any]] = []
        self.embedder_log: list[dict[str, Any]] = []
        self.thumbs: dict[str, bytes] = {}
        self.searxng = self._serve(self._searxng_handler())
        self.embedder = self._serve(self._embedder_handler())

    @staticmethod
    def _serve(handler: type[BaseHTTPRequestHandler]) -> ThreadingHTTPServer:
        class _Server(ThreadingHTTPServer):
            # TCPServer defaults to listen(5); 30 concurrent thumbnail fetches overflow it on Darwin.
            request_queue_size = 64

            def server_bind(self) -> None:
                socketserver.TCPServer.server_bind(self)
                self.server_name, self.server_port = self.server_address[:2]

        server = _Server((sc.LOOPBACK, 0), handler)
        server.daemon_threads = True
        threading.Thread(target=server.serve_forever, args=(0.05,), daemon=True).start()
        return server

    @property
    def searxng_base(self) -> str:
        return f"http://{sc.LOOPBACK}:{self.searxng.server_address[1]}"

    @property
    def private_base(self) -> str:
        return f"http://localhost:{self.searxng.server_address[1]}"

    @property
    def embedder_base(self) -> str:
        return f"http://{sc.LOOPBACK}:{self.embedder.server_address[1]}"

    def fill(self, text: str, i: int | str = "") -> str:
        """Replaces the placeholders of a recorded case."""
        return (
            text.replace("{searxng}", self.searxng_base)
            .replace("{private}", self.private_base)
            .replace("{i}", str(i))
        )

    def script(self, case: dict[str, Any]) -> None:
        """Sets the stand-ins up for one funnel case and clears the logs."""
        results: list[dict[str, Any]] = []
        searxng = case.get("searxng", {})
        for item in searxng.get("results", []) if isinstance(searxng, dict) else []:
            for i in range(item.get("repeat", 1)):
                results.append(
                    {
                        k: self.fill(v, i)
                        for k, v in item.items()
                        if k != "repeat" and isinstance(v, str)
                    }
                )
        with self.lock:
            self.results = results
            self.searxng_fails = searxng == "error"
            self.embedder_fails = case.get("embedder") == "error"
            self.searxng_log.clear()
            self.fetch_log.clear()
            self.embedder_log.clear()
            self.thumbs.clear()

    def _searxng_handler(self) -> type[BaseHTTPRequestHandler]:
        up = self

        class Handler(BaseHTTPRequestHandler):
            def _send(
                self, status: int, body: bytes, kind: str, extra: dict[str, str] | None = None
            ) -> None:
                self.send_response(status)
                self.send_header("Content-Type", kind)
                self.send_header("Content-Length", str(len(body)))
                for key, value in (extra or {}).items():
                    self.send_header(key, value)
                self.end_headers()
                self.wfile.write(body)

            def do_GET(self) -> None:
                parts = urlsplit(self.path)
                if parts.path == "/search":
                    with up.lock:
                        up.searxng_log.append({k: v[0] for k, v in parse_qs(parts.query).items()})
                        fails, results = up.searxng_fails, list(up.results)
                    if fails:
                        self._send(502, b"upstream engines failed", "text/plain")
                    else:
                        self._send(
                            200, json.dumps({"results": results}).encode(), "application/json"
                        )
                    return
                with up.lock:
                    up.fetch_log.append(
                        {
                            "host": (self.headers.get("Host") or "").split(":")[0],
                            "path": self.path,
                            "headers": dict(self.headers.items()),
                        }
                    )
                    payload = png(len(up.fetch_log))
                    up.thumbs[self.path] = payload
                if parts.path == "/redirect":
                    self._send(302, b"", "text/plain", {"Location": parse_qs(parts.query)["to"][0]})
                else:
                    self._send(200, payload, "image/png")

            def log_message(self, fmt: str, *args: object) -> None:
                """Silent."""

        return Handler

    def _embedder_handler(self) -> type[BaseHTTPRequestHandler]:
        up = self

        class Handler(BaseHTTPRequestHandler):
            def do_POST(self) -> None:
                length = int(self.headers.get("Content-Length", "0"))
                body = json.loads(self.rfile.read(length) or b"{}")
                with up.lock:
                    up.embedder_log.append(body)
                    fails = up.embedder_fails
                if fails or self.path != "/embeddings":
                    raw, status = b'{"error": "embedder failed"}', 500
                else:
                    rows = [
                        {"object": "embedding", "index": i, "embedding": embed(str(item))}
                        for i, item in enumerate(body.get("input", []))
                    ]
                    raw, status = json.dumps({"object": "list", "data": rows}).encode(), 200
                self.send_response(status)
                self.send_header("Content-Type", "application/json")
                self.send_header("Content-Length", str(len(raw)))
                self.end_headers()
                self.wfile.write(raw)

            def log_message(self, fmt: str, *args: object) -> None:
                """Silent."""

        return Handler

    def close(self) -> None:
        for server in (self.searxng, self.embedder):
            server.shutdown()
            server.server_close()


def embed(item: str) -> list[float]:
    """A deterministic stand-in vector (the embedder's model is the box rows' business)."""
    digest = hashlib.sha256(item.encode()).digest()
    return [(b - 128) / 128 for b in digest[:EMBEDDING_DIM]]


# -- targets ---------------------------------------------------------------------------------


class Target:
    """A service under test: its base URL, its token, and the stand-ins when the harness owns them."""

    def __init__(
        self,
        name: str,
        base: str,
        token: str,
        upstreams: Upstreams | None = None,
        process: subprocess.Popen | None = None,
        data_dir: str | None = None,
    ) -> None:
        self.name = name
        self.base = base
        self.token = token
        self.upstreams = upstreams
        self.process = process
        self.data_dir = data_dir

    def close(self) -> None:
        if self.process is not None:
            self.process.terminate()
            try:
                self.process.wait(timeout=10)
            except subprocess.TimeoutExpired:
                self.process.kill()
        if self.upstreams is not None:
            self.upstreams.close()


def reference_command() -> list[str]:
    """The Linux service, as this harness's own child process."""
    return [sys.executable, str(Path(__file__).resolve()), "serve-reference", "{port}"]


def start(name: str, argv: list[str]) -> Target:
    """Starts a service command against fresh stand-ins and waits for its `/health`."""
    upstreams = Upstreams()
    port = free_port()
    data_dir = tempfile.mkdtemp(prefix="image-conformance-")
    env = dict(os.environ)
    env.update(
        RAGON_SEARXNG_URL=upstreams.searxng_base,
        RAGON_SIGLIP_URL=upstreams.embedder_base,
        RAGON_DATA_DIR=data_dir,
        RAGON_IMAGE_SECRET=TEST_SECRET,
        RAGON_IMAGE_PORT=str(port),
    )
    env.pop("RAGON_VISION_URL", None)
    env.pop("RAGON_VISION_MODEL", None)
    process = subprocess.Popen([a.replace("{port}", str(port)) for a in argv], env=env, cwd=REPO)
    target = Target(name, f"http://{sc.LOOPBACK}:{port}", TEST_SECRET, upstreams, process, data_dir)
    deadline = time.monotonic() + START_TIMEOUT_S
    while time.monotonic() < deadline:
        if process.poll() is not None:
            target.close()
            raise RuntimeError(
                f"{name}: the service exited with {process.returncode} before /health"
            )
        try:
            if request(target.base, {"method": "GET", "path": "/health"}, {}, timeout=1)[0] == 200:
                return target
        except OSError:
            pass
        time.sleep(0.1)
    target.close()
    raise RuntimeError(f"{name}: no /health within {START_TIMEOUT_S:.0f} s")


def endpoint(base: str) -> Target:
    """A service already running on a node."""
    token = os.environ.get(SECRET_ENV, "")
    return Target("endpoint", base, token)


def targets() -> list[str]:
    """The targets this run checks: the reference always, then those the environment names."""
    names = ["reference"]
    if os.environ.get(SERVICE_CMD_ENV):
        names.append("command")
    if os.environ.get(ENDPOINT_ENV):
        names.append("endpoint")
    return names


def open_target(name: str) -> Target:
    if name == "reference":
        return start(name, reference_command())
    if name == "command":
        argv = json.loads(os.environ[SERVICE_CMD_ENV])
        if not isinstance(argv, list) or not argv or not all(isinstance(a, str) for a in argv):
            raise ValueError(f"{SERVICE_CMD_ENV} must be a JSON list of strings")
        return start(name, argv)
    return endpoint(os.environ[ENDPOINT_ENV])


# -- the checks ------------------------------------------------------------------------------


# What a funnel case counts among the stand-in's fetches, and how it names a wrong count.
_COUNTED: dict[str, tuple[Callable[[dict[str, Any]], bool], str]] = {
    "thumbnails": (lambda f: f["path"].startswith("/image_proxy"), "thumbnails fetched"),
    "full_requests": (
        lambda f: f["path"].startswith("/full/"),
        "full images fetched from a private address",
    ),
    "private_requests": (lambda f: f["host"] == "localhost", "fetches from the private host"),
}


def _answer_errors(
    expect: dict[str, Any], status: int, body: Any, constants: dict[str, Any]
) -> list[str]:
    errors = [] if status == expect["status"] else [f"status {status}, expected {expect['status']}"]
    errors += sc.shape_errors(body, expect.get("shape", {}))
    empty = {
        "response": constants["empty_response"],
        "instructions": constants["empty_instructions"],
    }
    if expect.get("answer") == "empty" and body != empty:
        errors.append(f"answer {body!r} is not the empty answer")
    return errors


def _searxng_errors(
    expect: dict[str, Any], searxng: list[dict[str, str]], constants: dict[str, Any]
) -> list[str]:
    if "searxng_queries" not in expect:
        return []
    queries = [r.get("q") for r in searxng]
    errors = [] if queries == expect["searxng_queries"] else [f"SearXNG queries {queries}"]
    wanted = constants["searxng_params"]
    errors += [
        f"SearXNG request {r} lacks {wanted}"
        for r in searxng
        if any(r.get(k) != v for k, v in wanted.items())
    ]
    return errors


def _fetch_errors(
    expect: dict[str, Any], fetches: list[dict[str, Any]], up: Upstreams
) -> list[str]:
    errors = []
    if "thumbnail_paths" in expect:
        wanted = sorted(up.fill(p) for p in expect["thumbnail_paths"])
        seen = sorted(f["path"] for f in fetches)
        if seen != wanted:
            errors.append(f"fetched {seen}, expected exactly {wanted}")
    for key, (counts, what) in _COUNTED.items():
        n = sum(1 for f in fetches if counts(f))
        if key in expect and n != expect[key]:
            errors.append(f"{n} {what}, expected {expect[key]}")
    headers = expect.get("thumbnail_headers", {})
    errors += [
        f"fetch {f['path']} sent {k}={f['headers'].get(k)!r}, expected {v!r}"
        for f in fetches
        for k, v in headers.items()
        if f["headers"].get(k) != v
    ]
    return errors


def funnel_errors(
    target: Target, case: dict[str, Any], status: int, body: Any, constants: dict[str, Any]
) -> list[str]:
    """Compares what the service asked its stand-ins and answered with a funnel case."""
    up = target.upstreams
    if up is None:
        raise ValueError("funnel cases need the harness's stand-ins")
    expect = case["expect"]
    with up.lock:
        searxng, fetches, embedder = list(up.searxng_log), list(up.fetch_log), list(up.embedder_log)
        thumbs = dict(up.thumbs)
    errors = _answer_errors(expect, status, body, constants)
    errors += _searxng_errors(expect, searxng, constants)
    errors += _fetch_errors(expect, fetches, up)
    if "embedder_calls" in expect:
        errors += _embedder_errors(embedder, expect["embedder_calls"], thumbs)
    return errors


def _data_uri_errors(items: list[Any], wanted: int, payloads: set[str]) -> list[str]:
    errors = (
        []
        if len(items) == wanted
        else [f"{len(items)} images sent to the embedder, expected {wanted}"]
    )
    for item in items:
        prefix, _, data = str(item).partition(",")
        if prefix != "data:image/jpeg;base64" or data not in payloads:
            return [*errors, "an embedder image is not a fetched thumbnail as a data URI"]
    return errors


def _embedder_errors(
    calls: list[dict[str, Any]], wanted: list[dict[str, Any]], thumbs: dict[str, bytes]
) -> list[str]:
    if len(calls) != len(wanted):
        return [f"{len(calls)} embedder calls, expected {len(wanted)}"]
    errors = []
    payloads = {base64.b64encode(t).decode() for t in thumbs.values()}
    for call, want in zip(calls, wanted, strict=True):
        if call.get("modality") != want["modality"]:
            errors.append(
                f"embedder modality {call.get('modality')!r}, expected {want['modality']!r}"
            )
        if "input" in want and call.get("input") != want["input"]:
            errors.append(f"embedder input {call.get('input')!r}, expected {want['input']!r}")
        if "thumbnails_as_data_uris" in want:
            errors += _data_uri_errors(
                call.get("input", []), want["thumbnails_as_data_uris"], payloads
            )
    return errors


def live_errors(
    target: Target, status: int, body: Any, count: int, constants: dict[str, Any], header: str
) -> list[str]:
    """The properties a real search's answer holds on any node (its results vary)."""
    if status != 200:
        return [f"status {status}"]
    errors = sc.shape_errors(body, {"response": "str", "instructions": "str"})
    if errors:
        return errors
    if body == {
        "response": constants["empty_response"],
        "instructions": constants["empty_instructions"],
    }:
        return []
    lines = body["response"].split("\n\n")
    if not 1 <= len(lines) <= count:
        errors.append(f"{len(lines)} images for a count of {count}")
    if body["instructions"] != constants["instructions_prefix"] + body["response"]:
        errors.append("the instructions do not restate the image lines verbatim")
    for line in lines:
        match = _MARKDOWN_LINE.fullmatch(line)
        if not match:
            errors.append(f"not an image line: {line[:200]!r}")
            continue
        errors += stored_image_errors(target, match.group(2))
    return errors


def stored_image_errors(target: Target, file_id: str) -> list[str]:
    """An image the answer names is served, as a JPEG, with metadata that names its source."""
    errors = []
    status, kind, raw = request(
        target.base, {"method": "GET", "path": f"/images/{file_id}.jpg"}, {}
    )
    if status != 200 or kind != "image/jpeg" or not raw.startswith(b"\xff\xd8\xff"):
        errors.append(f"/images/{file_id}.jpg: {status} {kind}")
    status, _, raw = request(target.base, {"method": "GET", "path": f"/images/{file_id}.json"}, {})
    meta = json.loads(raw or b"{}")
    if status != 200 or sc.shape_errors(meta, {"source_url": "str", "title": "str", "host": "str"}):
        return [*errors, f"/images/{file_id}.json: {status} {meta!r}"]
    source = urlsplit(meta["source_url"])
    if source.scheme not in ("http", "https"):
        errors.append(f"source {meta['source_url']!r} is not http(s)")
    if hashlib.sha256(meta["source_url"].encode()).hexdigest()[:16] != file_id:
        errors.append(f"{file_id} is not the first 16 hex digits of the source URL's SHA-256")
    if meta["host"] != (source.hostname or "").removeprefix("www."):
        errors.append(f"host {meta['host']!r} does not match the source URL")
    return errors


# -- the reference service -------------------------------------------------------------------


def serve_reference(port: int) -> None:
    """Runs the Linux service from this checkout, on loopback only, until killed."""
    sys.path.insert(0, str(REPO))
    from dreamference.chat import image_search_service as linux

    class Handler(linux._Handler):
        pass

    Handler.service = linux.build_service()
    Handler.expected = os.environ.get(linux.SECRET_ENV, "")

    class Server(ThreadingHTTPServer):
        def server_bind(self) -> None:
            # `HTTPServer.server_bind` asks DNS for the host's name, which stalls for 35 s on a Mac.
            socketserver.TCPServer.server_bind(self)
            self.server_name, self.server_port = self.server_address[:2]

    Server((sc.LOOPBACK, port), Handler).serve_forever()


if __name__ == "__main__":
    if len(sys.argv) == 3 and sys.argv[1] == "serve-reference":
        serve_reference(int(sys.argv[2]))
    else:
        sys.exit("usage: image_conformance.py serve-reference <port>")
