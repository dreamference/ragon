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

import contextlib
import io
import ipaddress
import itertools
import json
import os
import re
import shutil
import socket
import subprocess
import tempfile
import threading
import time
import warnings
import wave
from email import policy
from email.parser import BytesParser
from http.client import HTTPConnection
from http.server import BaseHTTPRequestHandler, HTTPServer
from pathlib import Path
from types import SimpleNamespace
from typing import Any, ClassVar
from unittest import mock
from urllib.parse import parse_qs, urlsplit

DATA = Path(__file__).parent / "data" / "sidecar_conformance" / "cases.json"
LOOPBACK = "127.0.0.1"
SIDECARS = ("search", "image", "speech", "forge")
IMAGE_TOKEN = "conformance"
_TYPES = {"str": str, "int": int, "float": (int, float), "bool": bool, "list": list, "dict": dict}


def load() -> dict[str, Any]:
    """Reads the recorded cases and the registry's caps; a case's `"#name"` shape is the sidecar's."""
    data = json.loads(DATA.read_text(encoding="utf-8"))
    for sidecar in data["sidecars"].values():
        named = sidecar.get("shapes", {})
        for case in sidecar["cases"]:
            if isinstance(case.get("shape"), str) and case["shape"].startswith("#"):
                case["shape"] = named[case["shape"][1:]]
    return data


def _list_shape_errors(
    value: Any, shape: list[Any], where: str, may_be_empty: bool = False
) -> list[str]:
    """Compares an answer that must be a list (non-empty unless allowed) with a one-element shape."""
    if not isinstance(value, list):
        return [f"{where}: expected a list, got {type(value).__name__}"]
    if not value and not may_be_empty:
        return [f"{where}: empty list"]
    return [
        e for i, item in enumerate(value) for e in shape_errors(item, shape[0], f"{where}[{i}]")
    ]


def shape_errors(value: Any, shape: Any, where: str = "$") -> list[str]:
    """Compares an answer's shape with the recorded one (keys and types, never values).

    Args:
        value (Any): The decoded JSON answer.
        shape (Any): A dict of key to shape, a one-element list (a non-empty list of that shape),
            `{"$list": shape}` (a list, possibly empty, of that shape), or a type name (`"str?"`
            also allows null). A key ending in `?` may be absent.
        where (str): The path, for messages.

    Returns:
        list[str]: What differs; empty when the shape matches. Extra keys are allowed.
    """
    if isinstance(shape, dict) and set(shape) == {"$list"}:
        return _list_shape_errors(value, [shape["$list"]], where, may_be_empty=True)
    if isinstance(shape, dict):
        return _dict_shape_errors(value, shape, where)
    if isinstance(shape, list):
        return _list_shape_errors(value, shape, where)
    return _type_errors(value, shape, where)


def _dict_shape_errors(value: Any, shape: dict[str, Any], where: str) -> list[str]:
    """Compares an object with a dict shape; a key ending in `?` may be absent."""
    if not isinstance(value, dict):
        return [f"{where}: expected an object, got {type(value).__name__}"]
    errors: list[str] = []
    for name, sub in shape.items():
        key = name.removesuffix("?")
        if key in value:
            errors += shape_errors(value[key], sub, f"{where}.{key}")
        elif key == name:
            errors.append(f"{where}.{key}: missing")
    return errors


def _type_errors(value: Any, shape: str, where: str) -> list[str]:
    """Compares a value with a type name; `"str?"` also allows null."""
    if shape.endswith("?"):
        return [] if value is None else _type_errors(value, shape[:-1], where)
    expected = _TYPES[shape]
    if isinstance(value, bool) and shape != "bool":
        return [f"{where}: expected {shape}, got bool"]
    return (
        []
        if isinstance(value, expected)
        else [f"{where}: expected {shape}, got {type(value).__name__}"]
    )


MAX_BODY = 1024 * 1024
SPEECH_MODEL = "Systran/faster-whisper-small"


def _audio_form(case: dict[str, Any]) -> tuple[str, bytes]:
    """Build the web or desktop client's recorded form from the SC11 clip."""
    kind = case["multipart_audio"]
    extension = "webm" if kind == "webm" else "wav"
    clip = b""
    if kind != "empty":
        with DATA.with_name(f"check.{extension}").open("rb") as stream:
            clip = stream.read(MAX_BODY + 1)
        if len(clip) > MAX_BODY:
            raise ValueError("audio fixture exceeds the byte limit")
    boundary = "ragon-conformance-audio"
    parts = []
    fields = {"model": SPEECH_MODEL, "response_format": "json"}
    if "prompt" in case:
        fields["prompt"] = case["prompt"]
    for name, value in fields.items():
        parts.append(
            f'--{boundary}\r\nContent-Disposition: form-data; name="{name}"\r\n\r\n{value}\r\n'.encode()
        )
    parts.append(
        (
            f'--{boundary}\r\nContent-Disposition: form-data; name="file"; filename="speech.{extension}"\r\n'
            f"Content-Type: audio/{extension}\r\n\r\n"
        ).encode()
    )
    parts.extend((clip, f"\r\n--{boundary}--\r\n".encode()))
    return f"multipart/form-data; boundary={boundary}", b"".join(parts)


def valid_audio(content_type: str, raw: bytes) -> bool:
    if not content_type.startswith("multipart/form-data;"):
        return False
    msg = BytesParser(policy=policy.default).parsebytes(
        b"Content-Type: " + content_type.encode("ascii") + b"\r\n\r\n" + raw
    )
    parts = list(msg.iter_parts())
    fields = {p.get_param("name", header="content-disposition"): p for p in parts}
    required = {"file", "model", "response_format"}
    if len(parts) != len(fields) or set(fields) not in (required, required | {"prompt"}):
        return False
    file = fields["file"]
    if (
        fields["model"].get_payload(decode=True) != SPEECH_MODEL.encode()
        or fields["response_format"].get_payload(decode=True) != b"json"
        or file.get_content_type() not in ("audio/wav", "audio/webm")
        or not file.get_filename()
    ):
        return False
    if file.get_content_type() == "audio/webm":
        return file.get_payload(decode=True) == DATA.with_name("check.webm").read_bytes()
    try:
        with wave.open(io.BytesIO(file.get_payload(decode=True)), "rb") as wav:
            size = wav.getnframes() * wav.getnchannels() * wav.getsampwidth()
            return 0 < size <= MAX_BODY and len(wav.readframes(wav.getnframes())) == size
    except (wave.Error, EOFError):
        return False


def decode_response(response, as_json=True):
    body = response.read(MAX_BODY + 1)
    if len(body) > MAX_BODY:
        raise ValueError("sidecar response exceeds the byte limit")
    if not as_json:
        return response.status, body.decode("utf-8", "replace")
    try:
        return response.status, json.loads(body or b"{}")
    except ValueError:
        if response.status >= 400:  # an error page or a throttle notice: keep the status
            return response.status, body.decode("utf-8", "replace")
        raise


def request(base: str, case: dict[str, Any], headers=None) -> tuple[int, Any]:
    """Send only to the loopback endpoint; returns the status and the decoded body."""
    status, body, _ = request_full(base, case, headers)
    return status, body


def request_full(base: str, case: dict[str, Any], headers=None) -> tuple[int, Any, dict[str, str]]:
    """Send only to the loopback endpoint. Redirects and proxies never receive credentials.

    Returns:
        tuple[int, Any, dict[str, str]]: The status, the decoded body (text when the case says
            `"json": false`) and the answer's headers with lower-case names.
    """
    dest = urlsplit(base)
    if dest.scheme != "http" or dest.hostname != LOOPBACK:
        raise ValueError("sidecar must be on loopback")
    data = None
    headers = {**case.get("headers", {}), **(headers or {})}
    if "body" in case:
        data = json.dumps(case["body"]).encode()
        headers["Content-Type"] = "application/json"
    elif case.get("multipart_audio"):
        headers["Content-Type"], data = _audio_form(case)
    elif "raw_body" in case:
        data = case["raw_body"].encode()
    # A search waits on the engines upstream (measured up to 10 s) and a transcription on the
    # model (up to 300 s): such cases carry their own timeout.
    default = 300 if case.get("multipart_audio") else 5
    client = HTTPConnection(dest.hostname, dest.port, timeout=case.get("timeout", default))
    try:
        client.request(case["method"], case["path"], body=data, headers=headers)
        response = client.getresponse()
        got = {k.lower(): v for k, v in response.getheaders()}
        try:
            status, body = decode_response(response, case.get("json", True))
        except Exception as err:
            err.exchange = (response.status, got)  # a throttle seen before the body failed
            raise
        return status, body, got
    finally:
        client.close()


def _query_of(case: dict[str, Any]) -> str:
    return parse_qs(urlsplit(case["path"]).query).get("q", [""])[0]


def _results(body: Any) -> list[Any]:
    results = body.get("results") if isinstance(body, dict) else None
    return results if isinstance(results, list) else []


def _failures(body: Any) -> list[Any]:
    failed = body.get("unresponsive_engines") if isinstance(body, dict) else None
    return failed if isinstance(failed, list) else []


def _results_or_failures(case, body):
    # Live engines may all refuse an address; then the client must be told why (search.rs).
    if _results(body) or _failures(body):
        return []
    return ["no results and no unresponsive engine named"]


def _query_echoed(case, body):
    query = body.get("query") if isinstance(body, dict) else None
    return [] if query == _query_of(case) else [f"query {query!r} is not {_query_of(case)!r}"]


def _http_urls(case, body):
    return [
        f"results[{i}].url is not http(s): {r.get('url')!r}"
        for i, r in enumerate(_results(body))
        if not str(r.get("url", "")).startswith(("http://", "https://"))
    ]


def _engine_in_engines(case, body):
    # A result that names its engines must list at least its own engine among them.
    return [
        f"results[{i}].engine {r.get('engine')!r} is not among its engines"
        for i, r in enumerate(_results(body))
        if "engines" in r
        and not (isinstance(r["engines"], list) and r.get("engine") in r["engines"])
    ]


def _failure_pairs(case, body):
    # The client splits each entry into an engine and a reason (search.rs, `Cause::of`).
    return [
        f"unresponsive_engines[{i}] is not [engine, reason]: {f!r}"
        for i, f in enumerate(_failures(body))
        if not (isinstance(f, list) and len(f) == 2 and all(isinstance(x, str) and x for x in f))
    ]


def _usable_http_url(value: Any) -> bool:
    try:
        parts = urlsplit(value) if isinstance(value, str) else None
        port = parts.port if parts else None  # ValueError for 'bad' and 65536
    except ValueError:
        return False
    return bool(parts and parts.scheme in ("http", "https") and parts.hostname) and port != 0


def _image_sources(case, body):
    # The image service keeps only results whose img_src is an http(s) address.
    results = _results(body)
    if not results or any(_usable_http_url(r.get("img_src")) for r in results):
        return []
    return ["no image result has an http(s) img_src"]


PROPERTIES = {
    "results_or_failures": _results_or_failures,
    "query_echoed": _query_echoed,
    "http_urls": _http_urls,
    "engine_in_engines": _engine_in_engines,
    "failure_pairs": _failure_pairs,
    "image_sources": _image_sources,
}


def case_errors(
    case: dict[str, Any], status: int, body: Any, headers: dict[str, str] | None = None
) -> list[str]:
    """Everything a recorded case expects of an answer: status, shape or text, and properties.

    Args:
        case (dict[str, Any]): The recorded case.
        status (int): The answer's HTTP status.
        body (Any): The decoded JSON answer, or the text when the case says `"json": false`.
        headers (dict[str, str] | None): The answer's headers (lower-case names); a case's
            `response_headers` (name to a part of the value) is checked when given.

    Returns:
        list[str]: What differs; empty when the answer conforms.
    """
    errors = [] if status == case["status"] else [f"status {status}, expected {case['status']}"]
    if "shape" in case:
        errors += shape_errors(body, case["shape"])
    if "text" in case and body.strip() != case["text"]:
        errors.append(f"text {body[:80]!r}, expected {case['text']!r}")
    for name in case.get("properties", ()):
        errors += PROPERTIES[name](case, body)
    errors += _voice_errors(case, body)
    errors += _header_errors(case, headers)
    errors += _path_errors(case, body)
    return errors


def _header_errors(case: dict[str, Any], headers: dict[str, str] | None) -> list[str]:
    """A case's `response_headers`: each named header holds the recorded part of a value."""
    if headers is None:
        return []
    return [
        f"header {name}: {headers.get(name)!r} lacks {part!r}"
        for name, part in case.get("response_headers", {}).items()
        if part not in headers.get(name, "")
    ]


def _path_errors(case: dict[str, Any], body: Any) -> list[str]:
    """A case's `equals_at` (dotted path to the value it must hold) and `text_has` (substrings)."""
    errors = []
    for dotted, want in case.get("equals_at", {}).items():
        value = body
        for key in dotted.split("."):
            value = value.get(key) if isinstance(value, dict) else None
        if value != want:
            errors.append(f"{dotted} is {value!r}, expected {want!r}")
    errors += [
        f"text lacks {part!r}"
        for part in case.get("text_has", ())
        if not isinstance(body, str) or part not in body
    ]
    return errors


def _voice_errors(case: dict[str, Any], body: Any) -> list[str]:
    """The speech cases' extras: fixed messages, missing form fields, a recorded word."""
    if not isinstance(body, dict):
        return []
    errors = [
        f"unexpected {key} message"
        for key in ("detail", "error")
        if key in case and body.get(key) != case[key]
    ]
    if "missing_fields" in case and isinstance(body.get("detail"), list):
        found = sorted(i["loc"] for i in body["detail"] if i.get("type") == "missing")
        if found != [["body", f] for f in sorted(case["missing_fields"])]:
            errors.append("wrong missing fields")
    if "word" in case and case["word"] not in re.findall(
        r"\w+", str(body.get("text", "")).casefold()
    ):
        errors.append(f"missing recorded word {case['word']!r}")
    return errors


def check_case(status: int, body: Any, case: dict[str, Any]) -> None:
    """Raises AssertionError naming the case when the answer does not conform (runner entry)."""
    errors = case_errors(case, status, body)
    if errors:
        raise AssertionError(f"{case['name']}: {errors}")


def image_headers(case, token):
    if not case.get("auth"):
        return {}
    if not token or len(token) > 1024 or not token.isascii() or not token.isprintable():
        raise ValueError("a configured test-node image credential is required")
    if case["auth"] == "authorized":
        return {"X-Ragon-Image-Token": token}
    if case["auth"] == "invalid":
        return {"X-Ragon-Image-Token": "invalid" if token != "invalid" else "invalid-test-value"}
    raise ValueError("unknown authorization case")


def non_loopback(
    sockets: list[tuple[str, int]], declared: set[int] = frozenset()
) -> list[tuple[str, int]]:
    """Returns the listening sockets C2 forbids: any address but loopback, bar declared ports."""
    return [(a, p) for a, p in sockets if a not in (LOOPBACK, "::1") and p not in declared]


ANSWERS = DATA.with_name("search_answers.json")
_LANGUAGE = re.compile(r"^(auto|all|[a-z]{2,3}(-[A-Z]{2})?)$")
_TIME_RANGES = ("", "day", "week", "month", "year")


def _search_refusal(args: dict[str, str]) -> tuple[int, Any] | None:
    """SearXNG's refusals of a search's arguments, or None for arguments it accepts."""
    if args.get("format", "html") in ("csv", "rss"):
        return 403, "<!doctype html><title>403 Forbidden</title>"
    if not args.get("q"):
        return 400, {"error": "No query"}
    page = args.get("pageno", "1")
    for name, ok in (
        ("language", _LANGUAGE.match(args.get("language", "auto"))),
        ("time_range", args.get("time_range", "") in _TIME_RANGES),
        ("pageno", page.isdigit() and int(page) >= 1),
    ):
        if not ok:
            return 400, {"error": f"Invalid value {args[name]} for parameter {name}"}
    return None


def search_answer(path: str) -> tuple[int, Any]:
    """What the Linux node's SearXNG answers a GET of `path`, from recorded answers.

    The stand-in's search and the reference the native service is held to: SearXNG's checks of
    `q`, `language`, `time_range` and `pageno`, its formats (json served, csv and rss refused with
    403, anything else falls back to HTML) and the recorded answers for a valid query.

    Args:
        path (str): The request's path and query string.

    Returns:
        tuple[int, Any]: The status and the JSON answer, or the text for a non-JSON answer.
    """
    url = urlsplit(path)
    if url.path == "/healthz":
        return 200, "OK"
    if url.path != "/search":
        return 404, {"error": "not found"}
    args = {k: v[0] for k, v in parse_qs(url.query, keep_blank_values=True).items()}
    refusal = _search_refusal(args)
    if refusal is not None:
        return refusal
    form = args.get("format", "html")
    if form != "json":
        return 200, "<!DOCTYPE html><html></html>"
    recorded = json.loads(ANSWERS.read_text(encoding="utf-8"))
    kind = "images" if "images" in args.get("categories", "").split(",") else "general"
    return 200, {**recorded[kind], "query": args["q"]}


FORGE_API_REFUSAL = {
    False: "Only signed in user is allowed to call APIs.",
    True: "access token does not exist [sha: conformance]",
}
FORGE_HEALTH = {
    "status": "pass",
    "description": "Ragon forge",
    "checks": {"cache:ping": [{"status": "pass"}], "database:ping": [{"status": "pass"}]},
}
FORGE_VERSION = "15.0.11+gitea-1.22.0"
FORGE_SWAGGER = {"info": {"version": FORGE_VERSION}, "basePath": "/forge/api/v1"}
WEB_SIGN_IN = "Sign in first with your Ragon username and password."
WEB_OTHER_SITES = "Requests from other sites are refused."


class _Handler(BaseHTTPRequestHandler):
    """Answers like the Linux sidecar named by `server.kind`, in the recorded shapes."""

    def _reply(self, status: int, body: Any) -> None:
        if isinstance(body, str):
            raw, kind = body.encode(), "text/plain; charset=utf-8"
        else:
            raw, kind = json.dumps(body).encode(), "application/json"
        self.send_response(status)
        self.send_header("Content-Type", kind)
        self.send_header("Content-Length", str(len(raw)))
        self.end_headers()
        self.wfile.write(raw)

    def do_GET(self) -> None:
        kind = self.server.kind  # type: ignore[attr-defined]
        if kind == "search":
            self._reply(*search_answer(self.path))
        elif kind == "image" and self.path == "/health":
            self._reply(200, {"status": "ok"})
        elif kind == "forge":
            self._forge()
        elif kind == "web":
            self._web()
        else:
            self._reply(404, {"error": "not found"})

    def _raw(self, status: int, kind: str, body: str, extra: dict[str, str] | None = None) -> None:
        raw = body.encode()
        self.send_response(status)
        self.send_header("Content-Type", kind)
        self.send_header("Content-Length", str(len(raw)))
        for name, value in (extra or {}).items():
            self.send_header(name, value)
        self.end_headers()
        self.wfile.write(raw)

    def _forge(self) -> None:
        """The Linux forge, signed out: sign-in required for the API and the pages."""
        path = self.path.split("?")[0]
        token = (self.headers.get("Authorization") or "").startswith("token ")
        if path == "/api/healthz":
            self._reply(200, FORGE_HEALTH)
        elif path == "/swagger.v1.json":
            self._reply(200, FORGE_SWAGGER)
        elif path.startswith(("/api/v1/", "/api/forgejo/v1/")):
            self._reply(401 if token else 403, {"message": FORGE_API_REFUSAL[token]})
        elif path == "/user/login":
            self._raw(
                200, "text/html; charset=utf-8", "<!DOCTYPE html><html><body>Sign in</body></html>"
            )
        elif path == "/.well-known/nodeinfo":
            self._raw(404, "text/plain; charset=utf-8", "Not Found")
        elif path.endswith(".git/info/refs"):
            self._raw(401, "text/plain; charset=utf-8", "Unauthorized")
        else:
            self._raw(
                303, "text/html; charset=utf-8", "See Other", {"Location": "/forge/user/login"}
            )

    def _web(self) -> None:
        """Ragon web, not paired: every route asks for a sign-in; the page says so."""
        headers = {
            "X-Content-Type-Options": "nosniff",
            "X-Frame-Options": "DENY",
            "Cache-Control": "no-store",
        }
        if self.path == "/":
            self._raw(
                401, "text/html; charset=utf-8", '<!doctype html><html data-unpaired="1">', headers
            )
        else:
            self._raw(401, "text/plain; charset=utf-8", WEB_SIGN_IN, headers)

    def _web_post(self) -> None:
        self._raw(403, "text/plain; charset=utf-8", WEB_OTHER_SITES)

    def do_POST(self) -> None:
        if self.server.kind == "web":  # type: ignore[attr-defined]
            self._web_post()
        else:
            self._post()

    def _post(self) -> None:
        kind = self.server.kind  # type: ignore[attr-defined]
        try:
            length = int(self.headers.get("Content-Length", "0"))
        except ValueError:
            length = -1
        if self.headers.get("Transfer-Encoding") or not 0 <= length <= MAX_BODY:
            self._reply(413, {"error": "request size unsupported"})
            return
        raw = self.rfile.read(length)
        if kind == "image" and self.path == "/search":
            try:
                body = json.loads(raw)
            except ValueError:
                body = None
            if self.headers.get("X-Ragon-Image-Token") != IMAGE_TOKEN:
                self._reply(403, {"error": "bad token"})
            elif not isinstance(body, dict) or not body.get("queries"):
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
            if valid_audio(self.headers.get("Content-Type", ""), raw):
                self._reply(200, {"text": "Sidecar check."})
            elif not self.headers.get("Content-Type", "").startswith("multipart/form-data;"):
                self._reply(
                    422,
                    {
                        "detail": [
                            {"loc": ["body", field], "type": "missing", "msg": "Field required"}
                            for field in ("file", "model")
                        ]
                    },
                )
            else:
                self._reply(
                    415,
                    {"detail": "Failed to decode audio. The provided file type is not supported."},
                )
        else:
            self._reply(404, {"error": "not found"})

    timeout = 5

    def log_message(self, fmt: str, *args: object) -> None:
        """Silences the access log."""


class StandInPlatform:
    """A node simulated in-process (loopback servers, caps, consent, status)."""

    name = "stand-in"
    # Models downloaded on first use, per sidecar (C5).
    MODELS: ClassVar[dict[str, str]] = {"image": "image-embedder", "speech": "speech-model"}

    def __init__(self) -> None:
        self.data = load()
        self.servers: dict[str, HTTPServer] = {}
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
            server = HTTPServer((LOOPBACK, 0), _Handler)
            server.kind = name  # type: ignore[attr-defined]
            threading.Thread(target=server.serve_forever, args=(0.03,), daemon=True).start()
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
        return [srv.socket.getsockname()[:2] for srv in self.servers.values()]

    def headers(self, case):
        return image_headers(case, IMAGE_TOKEN)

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


def on_node() -> bool:
    """Whether the run says it is on the node itself (`RAGON_SIDECAR_ON_NODE=1`).

    With forwarded ports, this machine's home and Docker are not the node's.
    """
    return os.environ.get("RAGON_SIDECAR_ON_NODE") == "1"


class LivePlatform:
    """A real node's sidecars on their real loopback ports (`RAGON_SIDECAR_LIVE=<platform>`)."""

    def __init__(self, name: str, image_token=None, pids=None, home=None) -> None:
        self.name = name
        self.home = home
        self.token = os.environ.get("RAGON_IMAGE_SECRET") if image_token is None else image_token
        self.pids = pids
        self.data = load()
        self.seen = None  # what the scan's one look at the machine found (`_look`)

    def port(self, name: str) -> int:
        """The live port of a sidecar, or of the forge's Git over SSH (`forge-ssh`).

        The recorded port, unless `RAGON_SIDECAR_PORTS` (a JSON object) names another: a CI job
        boots the sidecar on free ports, so nothing else on the machine can answer for it.
        """
        forge = self.data["sidecars"]["forge"]
        recorded = {n: s["port"] for n, s in self.data["sidecars"].items()}
        recorded["forge-ssh"] = forge["extra_ports"][0]
        moved = json.loads(os.environ.get("RAGON_SIDECAR_PORTS") or "{}")
        if (
            not isinstance(moved, dict)
            or not set(moved) <= set(recorded)
            or any(type(port) is not int or not 0 < port < 65536 for port in moved.values())
        ):
            raise ValueError("RAGON_SIDECAR_PORTS must map sidecars to ports")
        return {**recorded, **moved}[name]

    def base(self, sidecar: str) -> str:
        """The sidecar's base URL on its live port."""
        return f"http://{LOOPBACK}:{self.port(sidecar)}"

    def speech_status(self):
        from dreamference.chat.speech_sidecar import SpeechSidecar

        return SpeechSidecar.status_lines()[0]

    def service_allowance(self):
        """What the model server's start sets aside; with `home`, on the node of that home.

        conftest.py gives every test an empty home, where no forge was ever set up.
        """
        from dreamference.vllm_server.vllm_server_manager import VLLMServerManager

        home = {} if self.home is None else dict.fromkeys(("HOME", "USERPROFILE"), str(self.home))
        with mock.patch.dict(os.environ, home):
            return dict(VLLMServerManager.side_service_allowance())

    def headers(self, case):
        return image_headers(case, self.token)

    def listening(self, sidecar, process=None, system=None):
        """Inspect the configured listener process for each role, including unexpected ports.

        A Docker port proxy holds one of its container's sockets, and another user's is closed to
        the node's user: `_look` reads them all from what every user may see. It looks once, so
        every sidecar of this adapter is judged on the same listing.
        """
        import psutil

        process = process or psutil.Process
        pids = self.pids
        if pids is None:
            config = os.environ.get("RAGON_SIDECAR_PIDS", "")
            if not config or len(config) > 2048:
                raise ValueError("RAGON_SIDECAR_PIDS must map each sidecar to its listener PID")
            pids = json.loads(config)
        if (
            not isinstance(pids, dict)
            or sidecar not in pids
            or not set(pids) <= set(SIDECARS)
            or any(type(pid) is not int or pid <= 0 for pid in pids.values())
        ):
            raise ValueError("invalid sidecar process map")
        system = system or psutil
        pid = pids[sidecar]
        try:
            sockets = [
                (c.laddr.ip, c.laddr.port)
                for c in process(pid).net_connections(kind="tcp")
                if c.status == "LISTEN"
            ]
        except psutil.AccessDenied:
            sockets = None
        if self.seen is None:
            self.seen = self._look(system, pids, process)
        proxies, unread, published, named = self.seen
        if pid in proxies:
            of_container = [at for at, container in published if container == proxies[pid][0]]
            sockets = list(dict.fromkeys([*(sockets or []), *of_container]))
        elif sockets is None or pid in unread:
            raise ValueError(
                f"process {pid} is another user's and no Docker port proxy, so its sockets cannot "
                f"be read; listening sockets whose owner cannot be told: {named}"
            )
        if self.port(sidecar) not in {port for _, port in sockets}:
            raise ValueError("configured process does not own the sidecar listener")
        return sockets

    @staticmethod
    def _port_proxies(system) -> tuple[dict[int, tuple[str, tuple[str, int]]], set[int]]:
        """Docker's TCP port proxies: PID to (container address, published address and port).

        The second value holds the port proxies whose command line does not say what they publish.
        """
        proxies, unread = {}, set()
        for found in _readable_processes(system, ["name", "cmdline"]):
            words = found.info["cmdline"] or [""]
            if "docker-proxy" not in (found.info["name"], Path(words[0]).name):
                continue
            options = dict(itertools.pairwise(words))
            try:
                at = (options["-host-ip"], int(options["-host-port"]))
                if options["-proto"] == "tcp":
                    proxies[found.pid] = (options["-container-ip"], at)
            except (KeyError, ValueError):
                unread.add(found.pid)
        return proxies, unread

    def _look(self, system, pids: dict[str, int], process=None):
        """One look at every listening socket of the machine, whatever kind of process `pids` are.

        A socket belongs to its owner, or to the container of the proxy that names its address and
        port. One that nothing owns fails the scan when it is open beyond loopback and may be a
        sidecar's: on a scanned sidecar's port, on a port that a container of `pids` publishes, or
        on any port while a port proxy cannot be read. Any other is named in a warning.

        Returns:
            The port proxies and the unread ones (`_port_proxies`), the containers' sockets as
            (address and port, container), and the names of the sockets nothing owns.
        """
        import psutil

        proxies, unread = self._port_proxies(system)
        claimed = {at: container for container, at in proxies.values()}
        scanned = {proxies[pid][0] for pid in pids.values() if pid in proxies}
        ports = {at[1] for container, at in proxies.values() if container in scanned}
        ports |= {self.port(name) for name in pids}
        if "forge" in pids:
            ports.add(self.port("forge-ssh"))
        published, unowned = [], set()
        for c in _tcp_listeners(system, process or psutil.Process, ports, unread):
            at = (c.laddr.ip, c.laddr.port)
            container = proxies[c.pid][0] if c.pid in proxies else claimed.get(at)
            if container is not None:
                published.append((at, container))
            elif c.pid is None or c.pid in unread:
                unowned.add(at)
        named = ", ".join(f"{address} port {port}" for address, port in sorted(unowned)) or "none"
        if any(unread or at[1] in ports for at in non_loopback(sorted(unowned))):
            raise ValueError(
                "a socket open beyond loopback may be a sidecar's; "
                f"listening sockets whose owner cannot be told: {named}"
            )
        if unowned:
            warnings.warn(f"listening sockets whose owner cannot be told: {named}", stacklevel=3)
        return proxies, unread, published, named


_NETSTAT_TCP_PROTOS = ("tcp", "tcp4", "tcp6", "tcp46")


def _socket_key(ip: str, port: int) -> tuple[str, int]:
    """Canonical `(address, port)` key, clearing IPv6 link-local zone suffixes and embedded IDs."""
    text = ip.split("%", 1)[0]
    try:
        addr = ipaddress.ip_address(text)
    except ValueError:
        return (text, port)
    if isinstance(addr, ipaddress.IPv6Address) and addr.packed[:2] == b"\xfe\x80":
        addr = ipaddress.IPv6Address(b"\xfe\x80\x00\x00" + addr.packed[4:])
    return (str(addr), port)


def _parse_macos_netstat_listen(raw: str) -> tuple[str, int] | None:
    """One LISTEN `(ip, port)` from BSD/macOS `netstat -an -l -p tcp`, or None; raises on bad lines."""
    fields = raw.split()
    if not fields or not fields[0].startswith("tcp"):
        return None
    if fields[0] not in _NETSTAT_TCP_PROTOS or len(fields) < 5:
        raise ValueError(f"unreadable netstat line: {raw.strip()[:80]}")
    if len(fields) < 6 or fields[5] != "LISTEN":
        return None
    host, sep, port_text = fields[3].rpartition(".")
    if not sep or not host or not (port_text.isascii() and port_text.isdigit()):
        raise ValueError(f"unreadable netstat line: {raw.strip()[:80]}")
    port = int(port_text)
    if not 0 < port < 65536:
        raise ValueError(f"unreadable netstat line: {raw.strip()[:80]}")
    if host == "*":
        return ("0.0.0.0" if fields[0] in ("tcp", "tcp4") else "::", port)
    try:
        ipaddress.ip_address(host.split("%", 1)[0])
    except ValueError as err:
        raise ValueError(f"unreadable netstat line: {raw.strip()[:80]}") from err
    return (host, port)


def _macos_netstat_listeners(netstat=None) -> list[tuple[str, int]] | None:
    """Every listening TCP socket on macOS without root, from `netstat -an -l -p tcp`.

    None when netstat prints nothing at all: the table was withheld, which says nothing about what
    listens. macOS 27.0 does that to an ad-hoc signed program (a stand-alone Python) and to every
    program it starts.
    """
    if netstat is None:
        binary = shutil.which("netstat") or (
            "/usr/sbin/netstat" if Path("/usr/sbin/netstat").is_file() else None
        )
        if binary is None:
            raise ValueError("cannot list listening TCP sockets without root: netstat not found")
        done = subprocess.run(
            [binary, "-an", "-l", "-p", "tcp"],  # -l: IPv6 addresses in full
            capture_output=True,
            text=True,
            env={**os.environ, "LC_ALL": "C"},
            check=False,
            timeout=30,
        )
        if done.returncode != 0:
            raise ValueError(
                f"cannot list listening TCP sockets without root: netstat exited {done.returncode}"
            )
        output = done.stdout
    else:
        output = netstat()
    if not output.strip():
        return None
    if not any(line.split()[:1] == ["Proto"] for line in output.splitlines()):
        raise ValueError("unreadable netstat output: missing Proto header")
    found = [_parse_macos_netstat_listen(line) for line in output.splitlines()]
    return [at for at in found if at is not None]


def _port_held(address: str, port: int) -> bool:
    """Whether a socket, of any user, holds this machine's own `address` and `port`.

    Asked by binding it, which sends nothing and needs no table. Only a bind that succeeds says
    that nothing listens there: a refused one, whatever the reason, counts as held.
    """
    info = socket.getaddrinfo(address, port, type=socket.SOCK_STREAM, flags=socket.AI_NUMERICHOST)
    family, kind, proto, _, at = info[0]
    with socket.socket(family, kind, proto) as trial:
        try:
            trial.bind(at)
        except OSError:
            return True
    return False


def _probe_listeners(system, ports: set[int], owned: set) -> list[tuple[str, int]]:
    """What may listen on `ports` beyond loopback and is not `owned`, asked address by address.

    A machine that has only loopback interfaces has nothing beyond loopback; one that lists no
    interface at all has told nothing, which refuses.
    """
    import psutil

    interfaces = getattr(system, "net_if_addrs", psutil.net_if_addrs)()
    if not interfaces:
        raise ValueError("netstat printed nothing and no network interface is listed")
    addresses = {
        found.address
        for name, all_found in interfaces.items()
        if not name.startswith("lo")
        for found in all_found
        if found.family in (socket.AF_INET, socket.AF_INET6)
    }
    held = []
    for address in sorted(addresses):
        wildcards = ("::",) if ":" in address else ("0.0.0.0", "::")
        for port in sorted(ports):
            if any(_socket_key(ip, port) in owned for ip in (address, *wildcards)):
                continue
            if _port_held(address, port):
                held.append((address.split("%", 1)[0], port))
    return held


def _readable_processes(system, attrs: list[str]):
    """`process_iter`, except that a process which cannot be read is skipped, not fatal (#2550).

    On macOS a process that ends while its command line is read makes psutil fail with
    `sysctl(KERN_PROCARGS2) -> errno 0`, an OSError that `process_iter` does not catch: it stops the
    whole iteration, and a full parallel suite starts and ends processes all the time. A stand-in
    without `pids` and `Process` keeps its own `process_iter`.
    """
    import psutil

    if not (hasattr(system, "pids") and hasattr(system, "Process")):
        yield from system.process_iter(attrs)
        return
    for pid in system.pids():
        try:
            found = system.Process(pid)
            found.info = found.as_dict(attrs, ad_value=None)
        except (psutil.Error, OSError, SystemError):
            continue
        yield found


def _tcp_listeners(system, process, ports: set[int], unread: set[int]) -> list[Any]:
    """Every listening TCP connection on the machine, falling back on macOS without root.

    Without root and with netstat silent, the sockets of other users are only those found by
    probing `ports`; a port proxy that cannot be read makes any port matter, so that refuses.
    """
    import psutil

    try:
        return [c for c in system.net_connections(kind="tcp") if c.status == "LISTEN"]
    except psutil.AccessDenied:
        pass
    machine = _macos_netstat_listeners(getattr(system, "netstat", None))
    candidate_pids = (
        system.pids()
        if hasattr(system, "pids")
        else [found.pid for found in system.process_iter(["name", "cmdline"])]
    )
    connections, owned = [], set()
    for candidate_pid in candidate_pids:
        try:
            conns = process(candidate_pid).net_connections(kind="tcp")
        except (psutil.Error, OSError, SystemError):
            continue
        for conn in conns:
            if conn.status == "LISTEN":
                connections.append(
                    SimpleNamespace(status="LISTEN", laddr=conn.laddr, pid=candidate_pid)
                )
                owned.add(_socket_key(conn.laddr.ip, conn.laddr.port))
    if machine is None:
        if unread:
            raise ValueError("netstat printed nothing and a port proxy cannot be read")
        warnings.warn(
            "netstat printed nothing (macOS withholds the socket table from a program it does not "
            f"trust, and from its children): only ports {sorted(ports)} were probed for another "
            "user's sockets",
            stacklevel=4,
        )
        machine = _probe_listeners(system, ports, owned)
    for ip, port in machine:
        if _socket_key(ip, port) not in owned:
            laddr = SimpleNamespace(ip=ip, port=port)
            connections.append(SimpleNamespace(status="LISTEN", laddr=laddr, pid=None))
    return connections


# Live searches reach public engines (rule I4 PACING): at most one request per engine every 10 s,
# so a live run sends one search per 10 s, stops at the first named refusal, never retries, and
# runs only where `RAGON_SIDECAR_LIVE_SEARCH_OK=1` is set (a box whose engines are not throttled).
PACE_SECONDS = 10.0
# What an engine's reason may say; a superset of what the client reads (search.rs, `Cause::of`).
REFUSAL_WORDS = (
    "access denied",
    "blocked",
    "captcha",
    "forbidden",
    "rate",
    "suspended",
    "throttl",
    "too many requests",
    "403",
    "429",
)
THROTTLE_STATUSES = (429, 503)


class LiveStoppedError(Exception):
    """A live search run must end: an engine refused, or the host may not run it."""


def _reaches_engines(case: dict[str, Any]) -> bool:
    """A live search: the metasearch GET, or the image service's POST that forwards queries."""
    path = case["path"].split("?")[0]
    if path != "/search":
        return False
    if case["method"] == "GET":
        return True
    body = case.get("body") or {}
    return case["method"] == "POST" and bool(body.get("queries")) and case.get("auth") != "invalid"


def _image_post(case: dict[str, Any]) -> bool:
    """The image service's POST /search that forwards queries to engines the runner cannot see."""
    return case["method"] == "POST" and _reaches_engines(case)


@contextlib.contextmanager
def _file_lock(path: Path):
    """An exclusive lock across processes (pytest workers, both runners), on any platform."""
    path.parent.mkdir(parents=True, exist_ok=True)
    with path.open("a+b") as handle:
        if os.name == "nt":
            import msvcrt

            handle.seek(0)
            msvcrt.locking(handle.fileno(), msvcrt.LK_LOCK, 1)
            try:
                yield
            finally:
                handle.seek(0)
                msvcrt.locking(handle.fileno(), msvcrt.LK_UNLCK, 1)
        else:
            import fcntl

            fcntl.flock(handle, fcntl.LOCK_EX)
            try:
                yield
            finally:
                fcntl.flock(handle, fcntl.LOCK_UN)


def run_id() -> str:
    """The measurement run: one id for every runner and worker started together.

    `RAGON_SIDECAR_RUN_ID` names it explicitly; else pytest-xdist's run id (shared by its workers);
    else the process (a single pytest process). A refusal stops its own run only: a later run,
    started on purpose, may execute. The ten seconds between searches hold across runs.
    """
    return (
        os.environ.get("RAGON_SIDECAR_RUN_ID")
        or os.environ.get("PYTEST_XDIST_TESTRUNUID")
        or f"pid-{os.getpid()}"
    )


def throttled(case: dict[str, Any], status: int, body: Any, headers: dict[str, str]) -> str | None:
    """Names a refusal the answer carries: the HTTP status, Retry-After, or an engine's reason."""
    if not _reaches_engines(case):
        return None
    unexpected_403 = status == 403 and case["status"] != 403  # a refused search, not a recorded one
    if (
        status in THROTTLE_STATUSES
        or unexpected_403
        or (status >= 400 and "retry-after" in headers)
    ):
        return f"HTTP {status}"
    for failure in _failures(body):
        reason = " ".join(map(str, failure)).lower()
        if any(word in reason for word in REFUSAL_WORDS):
            return str(failure[0]) if failure else "engine"
    return None


def _refusals(data: dict[str, Any]) -> dict[str, str]:
    """The refusals by run, from the state file of this or an older format.

    Older heads wrote a bare string, or one `{"run", "engine"}` record: the first names no run (it
    stops none), the second is one run's entry. The last-dispatch time is kept either way.
    """
    kept = data.get("refused")
    if isinstance(kept, dict) and set(kept) == {"run", "engine"}:
        return {str(kept["run"]): str(kept["engine"])}
    if isinstance(kept, dict):
        return {str(run): str(engine) for run, engine in kept.items()}
    return {}


class SearchPacer:
    """The one run state of live searches: the interval, the refusal, the permission.

    Every live request goes through `session`, which owns the state exclusively (a thread lock in
    this process, a file lock across processes) from the check through the recorded answer, so a
    refusal is known before the next request, whichever runner, thread or worker sends it.
    `state=None` keeps the state in memory (the offline stand-in and unit tests).
    """

    def __init__(
        self,
        interval: float = PACE_SECONDS,
        clock=time.time,
        sleep=time.sleep,
        live: bool = True,
        state: Path | None = None,
        run: str | None = None,
    ):
        self.interval, self.clock, self.sleep, self.live = interval, clock, sleep, live
        self.state = state
        self.run = run
        self._memory: dict[str, Any] = {}
        self._thread_lock = threading.RLock()
        self._local = threading.local()

    def _run(self) -> str:
        return self.run or run_id()

    def _read(self) -> dict[str, Any]:
        if self.state is None:
            return self._memory
        try:
            return json.loads(self.state.read_text(encoding="utf-8"))
        except (OSError, ValueError):
            return {}

    def _write(self, data: dict[str, Any]) -> None:
        if self.state is None:
            self._memory = data
        else:
            self.state.write_text(json.dumps(data), encoding="utf-8")

    @contextlib.contextmanager
    def _own(self):
        """The state, exclusively: re-entrant for the thread inside a session, else waits."""
        if getattr(self._local, "held", False):
            yield
            return
        with self._thread_lock:
            guard = (
                contextlib.nullcontext()
                if self.state is None
                else _file_lock(self.state.with_name(self.state.name + ".lock"))
            )
            with guard:
                self._local.held = True
                try:
                    yield
                finally:
                    self._local.held = False

    @property
    def refused(self) -> str | None:
        """The refusal of this run, if one was recorded."""
        return _refusals(self._read()).get(self._run())

    def before(self, case: dict[str, Any]) -> None:
        """Checks permission, refusal and time before any transport; raises LiveStoppedError."""
        if not _reaches_engines(case):
            return
        if self.live and _image_post(case):
            raise LiveStoppedError(
                "an image search on a running node reaches engines the runner cannot see: "
                "its cases run on fixture upstreams only"
            )
        if self.live and os.environ.get("RAGON_SIDECAR_LIVE_SEARCH_OK") != "1":
            raise LiveStoppedError("live searches need RAGON_SIDECAR_LIVE_SEARCH_OK=1 on this box")
        with self._own():
            data = self._read()
            if self.refused:
                raise LiveStoppedError(f"stopped after a refusal: {self.refused}")
            if "last" in data:
                self.sleep(max(0.0, self.interval - (self.clock() - data["last"])))
            data["last"] = self.clock()
            self._write(data)

    def after(
        self, case: dict[str, Any], body: Any, status: int = 200, headers: dict | None = None
    ) -> None:
        """Records the first refusal an answer carries; no live search of this run follows it."""
        engine = throttled(case, status, body, headers or {})
        if engine:
            with self._own():
                data = self._read()
                refusals = _refusals(data)
                refusals.setdefault(self._run(), engine)  # each run keeps its own stop
                data["refused"] = refusals
                self._write(data)

    @contextlib.contextmanager
    def session(self, case: dict[str, Any]):
        """One live request, from the check to the recorded answer, under exclusive ownership."""
        with self._own():
            self.before(case)
            yield


# The one pacer every live runner uses (its state file is shared by all processes of a run).
LIVE_PACER = SearchPacer(
    state=Path(
        os.environ.get("RAGON_SIDECAR_PACER_STATE")
        or Path(tempfile.gettempdir()) / "ragon-sidecar-live-pacer.json"
    )
)


def paced_request(pacer: SearchPacer, base: str, case: dict[str, Any], headers=None):
    """`request_full` for a live node: paced, and the run stops after a refusal."""
    with pacer.session(case):
        try:
            status, body, got = request_full(base, case, headers)
        except Exception as err:
            if exchange := getattr(err, "exchange", None):
                pacer.after(case, None, *exchange)
            raise
        pacer.after(case, body, status, got)
    return status, body, got


SEARCH_SETTING = "RAGON_SIDECAR_LIVE_SEARCH_OK"
RECORDED_SEARCH = "recorded"
SEARCH_MODES = {"0", "1", RECORDED_SEARCH}
SEARCH_SIDECARS = {"search", "image"}
SEARCH = "search"
SUCCESS = 200
REQUEST_FIELDS = ("method", "path", "body", "auth")


def search_mode() -> str:
    """Read the explicit search setting for a live conformance node."""
    mode = os.environ.get(SEARCH_SETTING, "")
    if mode not in SEARCH_MODES:
        raise AssertionError(f"{SEARCH_SETTING} must be 0, 1, or {RECORDED_SEARCH}")
    return mode


def require_recorded_search(sidecar: str, case: dict[str, Any]) -> None:
    """Refuse an unrecorded search before contacting the node."""
    known = load()["sidecars"][sidecar]["cases"]
    if not any(all(case.get(key) == item.get(key) for key in REQUEST_FIELDS) for item in known):
        raise AssertionError(f"unrecorded search: {case['name']}")


def recorded_search_request(base: str, sidecar: str, case: dict[str, Any], headers):
    """Check the request and require an actual result from the recorded engines."""
    require_recorded_search(sidecar, case)
    status, body, response_headers = request_full(base, case, headers)
    searched = sidecar == SEARCH and case["status"] == SUCCESS and _reaches_engines(case)
    if searched and (
        not isinstance(body, dict) or not body.get("results") or body.get("unresponsive_engines")
    ):
        raise AssertionError(f"recorded engines did not answer: {case['name']}")
    return status, body, response_headers


class SearchEndpoint:
    """One search service on a loopback address (`RAGON_SIDECAR_SEARCH_URL`), the others absent.

    The search-only live run: the Linux node's SearXNG, or the native Windows service on a hosted
    runner that has no image, speech or forge sidecar. A client on another machine reaches a node's
    service through a forwarded loopback port (`ssh -L 8888:127.0.0.1:8888 <node>`).
    """

    def __init__(self, url: str) -> None:
        self.url = url.rstrip("/")
        self.name = f"search at {self.url}"

    def base(self, sidecar: str) -> str:
        """The service's base URL; only the search sidecar is here."""
        if sidecar != "search":
            raise ValueError("a search endpoint serves only the search cases")
        return self.url

    def headers(self, case):
        """Search sends no credential."""
        return {}


def _night_alternatives(night, question):
    """Expand a case into ordered, explicitly attributed requests."""
    if "engine" in question:
        raise ValueError("use the case engine list to name an engine")
    if "engines" not in question:
        return [question]
    engines = question["engines"]
    if not isinstance(engines, list) or not engines:
        raise ValueError("the case needs at least one engine")
    seen = set()
    alternatives = []
    for engine in engines:
        name = engine["engine"]
        if (
            len(name) > 64
            or not re.fullmatch(r"[a-zA-Z0-9][a-zA-Z0-9_-]*(?: [a-zA-Z0-9][a-zA-Z0-9_-]*)*", name)
            or name in seen
        ):
            raise ValueError("invalid or duplicate engine")
        seen.add(name)
        alternative = {
            **question,
            "engine": name,
            "url": engine["url"],
            "plain_url": engine["plain_url"],
        }
        night.validate_question(alternative)
        alternatives.append(alternative)
    return alternatives


def _night_exchange(night, send, url, method="GET", body=None):
    """Return a response or a fixed label for an allowed transport failure."""
    from http.client import HTTPException
    from urllib.error import URLError

    try:
        return send(url, method, body), None
    except (OSError, HTTPException, ValueError) as error:
        cause = error.reason if isinstance(error, URLError) else error
        for error_type, label in (
            (socket.gaierror, "no name"),
            (ConnectionRefusedError, "connection refused"),
            (TimeoutError, "timeout"),
        ):
            if isinstance(cause, error_type):
                return None, label
    return None, None


def _night_engine_refusal(night, question, raw):
    """Match only the configured engine against the service's structured refusal."""
    try:
        body = json.loads(raw)
    except (ValueError, RecursionError):
        return None
    if (
        isinstance(body, dict)
        and not body.get("results")
        and any(
            isinstance(pair, list)
            and pair
            and pair[0] == question.get("engine")
            and night.engine_refusal({"unresponsive_engines": [pair]})
            for pair in _failures(body)
        )
    ):
        return body
    return None


def _night_response(night, question, status, raw):
    """Classify a response and identify a refusal that still needs a direct probe."""
    if status in night.LIMITS:
        return night.UNKNOWN, f"HTTP {status}"
    refusal = _night_engine_refusal(night, question, raw)
    if status in (401, 403):
        return night.UNKNOWN, "engine refusal" if refusal is not None else None
    if status != question.get("status", 200):
        return night.UNKNOWN, None
    if refusal is not None:
        stripped = json.dumps({**refusal, "unresponsive_engines": []}).encode()
        kind = night.classify(status, stripped, question)
        if refusal.get("results") == [] and kind == night.RIGHT:
            return night.UNKNOWN, "engine refusal"
        return night.WRONG, None
    kind = night.classify(status, raw, question)
    return (night.UNKNOWN if kind == night.OUTAGE else kind), None


def _night_probe_failed(night, question, send):
    """Corroborate the refusal at the engine itself, with a plain GET."""
    if not (url := question.get("plain_url")):
        return False
    response, cause = _night_exchange(night, send, url)
    if response is None:
        return cause is not None
    status, _, raw = response
    return status in night.LIMITS or (
        status in (200, 401, 403) and _night_engine_refusal(night, question, raw) is not None
    )


def _night_ask(night, question, clock, sleep, send, record):
    """Wait out temporary statuses, then classify the case and report its attempts."""
    method = question.get("method", night.GET)
    tries = len(night.RETRY) + 1 if question.get("repeat", method == night.GET) else 1
    for attempt in range(1, tries + 1):
        start = clock()
        response, cause = _night_exchange(
            night, send, question["url"], method, question.get("body")
        )
        wait = None
        kind = night.UNKNOWN
        if response is not None:
            status, delay, raw = response
            kind, cause = _night_response(night, question, status, raw)
            if status in night.LIMITS and attempt < tries:
                wait = night.retry_wait(
                    delay, clock(), night.RETRY[attempt - 1], night.random.random
                )
        confirmed = wait is None and cause and _night_probe_failed(night, question, send)
        if confirmed:
            kind = night.OUTAGE
        row = {
            "service": question["service"],
            "question": question["question"],
            "kind": kind,
            "attempt": attempt,
            "start": start,
            "end": clock(),
            "wait": wait or 0,
        }
        if "engine" in question:
            row["engine"] = question["engine"]
        if confirmed:
            row["cause"] = cause
        record(row)
        if wait is None:
            return kind, cause
        sleep(wait)
    raise AssertionError("question has no attempts")


def _night_case(night, alternatives, refused, clock, ask):
    """Stop trying a case at its first answer or unexplained failure."""
    skipped = []
    for question in alternatives:
        service, name = question["service"], question.get("engine")
        cause = refused.get((service, name))
        if cause is None:
            kind, cause = ask(question)
            if kind != night.OUTAGE or name is None:
                return kind, []
            refused[service, name] = cause
        skipped.append(
            {
                "service": service,
                "question": question["question"],
                "engine": name,
                "cause": cause,
                "time": clock(),
            }
        )
    return night.OUTAGE, skipped


def run_night_search(source: Path, output: Path, *, clock=time.time, sleep=time.sleep, send=None):
    """Run the nightly service plan with ordered per-case engine alternatives.

    Plans use the real-services question fields. A search case can add `engines`: an ordered list
    of objects with `engine` (a stable name within its service kind), `url`, and `plain_url`.
    The direct probe is supplied by the plan and goes to the engine without the product in front.
    """
    import fcntl

    from scripts import real_services as night

    send = send or night.exchange
    output = output.resolve()
    lock_path = output.with_name(output.name + ".lock")
    with lock_path.open("a") as lock:
        fcntl.flock(lock, fcntl.LOCK_EX | fcntl.LOCK_NB)
        receipt: dict[str, Any] = {
            "start": clock(),
            "end": None,
            "result": night.UNKNOWN,
            "requests": [],
            "skipped": [],
        }
        night.publish(output, receipt)
        plan = night.read_plan(source)
        cases = [_night_alternatives(night, question) for question in plan["questions"]]
        receipt.update({key: plan[key] for key in ("line", "commit", "sums")})
        night.publish(output, receipt)

        def record(row):
            receipt["requests"].append(row)
            night.publish(output, receipt)

        def ask(question):
            if "engine" not in question:
                return night.ask(question, clock, sleep, night.random.random, send, record), None
            return _night_ask(night, question, clock, sleep, send, record)

        refused: dict[tuple[str, str], str] = {}
        kinds = set()
        for alternatives in cases:
            kind, skipped = _night_case(night, alternatives, refused, clock, ask)
            if skipped:
                receipt["skipped"].extend(skipped)
                night.publish(output, receipt)
            kinds.add(kind)
        end = clock()
        if end < receipt["start"]:
            kinds.add(night.UNKNOWN)
        result = (
            night.WRONG
            if kinds & {night.UNKNOWN, night.WRONG}
            else (night.OUTAGE if night.OUTAGE in kinds else night.RIGHT)
        )
        receipt.update(end=end, result=result)
        night.publish(output, receipt)
        return result


def _night_main() -> int:
    import argparse
    import sys

    # Direct invocation from a checkout has only tests/ on its module search path.
    sys.path.insert(0, str(Path(__file__).resolve().parents[1]))
    from scripts import real_services as night

    parser = argparse.ArgumentParser(
        description="Run the nightly service plan with search-engine isolation.", allow_abbrev=False
    )
    parser.add_argument("--plan", type=Path, required=True)
    parser.add_argument("--output", type=Path, default=Path("real-services.json"))
    args = parser.parse_args()
    try:
        return 0 if run_night_search(args.plan, args.output) == night.RIGHT else 1
    except BlockingIOError:
        sys.stderr.write("real-services: a writer is already running\n")
    except (OSError, ValueError, KeyError, TypeError, AttributeError, RecursionError):
        sys.stderr.write("real-services: cannot read the plan or write the receipt\n")
    return 2


if __name__ == "__main__":
    raise SystemExit(_night_main())
