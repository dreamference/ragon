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

import io
import json
import os
import re
import threading
import wave
from email import policy
from email.parser import BytesParser
from http.client import HTTPConnection
from http.server import BaseHTTPRequestHandler, HTTPServer
from pathlib import Path
from typing import Any, ClassVar
from urllib.parse import urlsplit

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


def decode_response(response):
    body = response.read(MAX_BODY + 1)
    if len(body) > MAX_BODY:
        raise ValueError("sidecar response exceeds the byte limit")
    return response.status, json.loads(body or b"{}")


def request(base: str, case: dict[str, Any], headers=None) -> tuple[int, Any]:
    """Send only to the loopback endpoint. Redirects and proxies never receive credentials."""
    dest = urlsplit(base)
    if dest.scheme != "http" or dest.hostname != LOOPBACK:
        raise ValueError("sidecar must be on loopback")
    data = None
    headers = dict(headers or {})
    if "body" in case:
        data = json.dumps(case["body"]).encode()
        headers["Content-Type"] = "application/json"
    elif case.get("multipart_audio"):
        headers["Content-Type"], data = _audio_form(case)
    elif "raw_body" in case:
        data = case["raw_body"].encode()
    client = HTTPConnection(
        dest.hostname, dest.port, timeout=300 if case.get("multipart_audio") else 5
    )
    try:
        client.request(case["method"], case["path"], body=data, headers=headers)
        return decode_response(client.getresponse())
    finally:
        client.close()


def check_case(status: int, body: Any, case: dict[str, Any]) -> None:
    """Check the wire contract and any stable word from the recorded speech."""
    if status != case["status"]:
        raise AssertionError(f"{case['name']}: HTTP {status}, expected {case['status']}")
    errors = shape_errors(body, case["shape"])
    if errors:
        raise AssertionError(f"{case['name']}: {errors}")
    for key in ("detail", "error"):
        if key in case and body[key] != case[key]:
            raise AssertionError(f"{case['name']}: unexpected {key} message")
    if "missing_fields" in case:
        locations = [item["loc"] for item in body["detail"] if item["type"] == "missing"]
        if sorted(locations) != [["body", field] for field in sorted(case["missing_fields"])]:
            raise AssertionError(f"{case['name']}: wrong missing fields")
    if "word" in case and case["word"] not in re.findall(r"\w+", body["text"].casefold()):
        raise AssertionError(f"{case['name']}: missing recorded word {case['word']!r}")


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


class _Handler(BaseHTTPRequestHandler):
    """Answers like the Linux sidecar named by `server.kind`, in the recorded shapes."""

    def _reply(self, status: int, body: Any) -> None:
        raw = json.dumps(body).encode()
        self.send_response(status)
        self.send_header("Content-Type", "application/json")
        self.send_header("Content-Length", str(len(raw)))
        self.end_headers()
        self.wfile.write(raw)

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


class LivePlatform:
    """A real node's sidecars on their real loopback ports (`RAGON_SIDECAR_LIVE=<platform>`)."""

    def __init__(self, name: str, image_token=None, pids=None) -> None:
        self.name = name
        self.token = os.environ.get("RAGON_IMAGE_SECRET") if image_token is None else image_token
        self.pids = pids
        self.data = load()

    def base(self, sidecar: str) -> str:
        """The sidecar's base URL on its recorded port."""
        return f"http://{LOOPBACK}:{self.data['sidecars'][sidecar]['port']}"

    def speech_status(self):
        from dreamference.chat.speech_sidecar import SpeechSidecar

        return SpeechSidecar.status_lines()[0]

    def service_allowance(self):
        from dreamference.vllm_server.vllm_server_manager import VLLMServerManager

        return dict(VLLMServerManager.side_service_allowance())

    def headers(self, case):
        return image_headers(case, self.token)

    def listening(self, sidecar, process=None):
        """Inspect the configured listener process for each role, including unexpected ports."""
        if process is None:
            from psutil import Process

            process = Process
        pids = self.pids
        if pids is None:
            config = os.environ.get("RAGON_SIDECAR_PIDS", "")
            if not config or len(config) > 2048:
                raise ValueError("RAGON_SIDECAR_PIDS must map each sidecar to its listener PID")
            pids = json.loads(config)
        if (
            not isinstance(pids, dict)
            or set(pids) != set(SIDECARS)
            or any(type(pid) is not int or pid <= 0 for pid in pids.values())
        ):
            raise ValueError("invalid sidecar process map")
        sockets = [
            (c.laddr.ip, c.laddr.port)
            for c in process(pids[sidecar]).net_connections(kind="tcp")
            if c.status == "LISTEN"
        ]
        if self.data["sidecars"][sidecar]["port"] not in {port for _, port in sockets}:
            raise ValueError("configured process does not own the sidecar listener")
        return sockets
