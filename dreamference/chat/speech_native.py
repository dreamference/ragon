"""The speech-to-text sidecar of a macOS node: a native CPU server behind the same interface.

Specified in specs/DREAMFERENCE_RAGON_NODE_SIDECARS.md §3 (row SC8; M1, C1 to C5). On Linux the
sidecar is the speaches container (`speech_sidecar.py`); a Mac node has no container, so this
server answers the same `POST /v1/audio/transcriptions` (multipart `file`, `model`,
`response_format`) with the same JSON (`{"text": ...}`) on `127.0.0.1:8100`, which `ragon web`'s
`/api/transcribe` and the app already call. The model runs on the CPU (owner answer Q63), so the
speech work never takes GPU time or memory from the engine.

The speech model is behind `Transcriber`: the node's packed runtime supplies `FasterWhisper`
(imported only when used); tests and conformance runs use `StandInTranscriber`.

A transcriber that is missing or fails answers 503 with the reason (C4), never a crash of the
server. The server refuses to bind anything but loopback (C2).
"""

import json
import plistlib
import sys
from email.parser import BytesParser
from email.policy import HTTP
from http import HTTPStatus
from http.server import ThreadingHTTPServer
from pathlib import Path
from typing import Final

from dreamference.chat import footprint_watchdog
from dreamference.chat.sidecar_http_server import SidecarHTTPServer, discard_unread
from dreamference.chat.sidecar_request_handler import SidecarRequestHandler
from dreamference.chat.speech_faster_whisper import MODEL, FasterWhisper
from dreamference.chat.speech_stand_in import StandInTranscriber
from dreamference.chat.speech_transcriber import Transcriber
from dreamference.chat.speech_unavailable import SpeechUnavailable
from dreamference.chat.speech_undecodable import SpeechUndecodable

__all__ = [
    "FasterWhisper",
    "SpeechHandler",
    "SpeechUnavailable",
    "StandInTranscriber",
    "Transcriber",
    "launchd_plist",
    "make_server",
    "parse_multipart",
]

LOOPBACK: Final[str] = "127.0.0.1"
PORT: Final[int] = 8100
LAUNCHD_LABEL: Final[str] = "ai.dreamference.ragon.speech"
ROLE_ACCOUNT: Final[str] = "_ragon"
# The memory cap (C3, M1): faster-whisper small on the CPU needs about 1 GiB; the registry's
# platform entry may override it when the plist is built.
DEFAULT_MEMORY_LIMIT_BYTES: Final[int] = 2 * 1024**3
MAX_UPLOAD_BYTES: Final[int] = 100 * 1024 * 1024
SIDECAR_UNAVAILABLE: Final[str] = "not available on this node"
BOUNDARY_MARKER: Final[str] = "boundary="
HEALTH_PATH: Final[str] = "/health"
TRANSCRIPTIONS_PATH: Final[str] = "/v1/audio/transcriptions"
FILE_FIELD: Final[str] = "file"
PROMPT_FIELD: Final[str] = "prompt"
UNDECODABLE_DETAIL: Final[str] = "Failed to decode audio. The provided file type is not supported."
THROTTLE_SECONDS: Final[int] = 10


def parse_multipart(content_type: str, body: bytes) -> dict[str, tuple[str, bytes]]:
    """Splits a multipart/form-data body.

    Args:
        content_type (str): The Content-Type header, with its boundary.
        body (bytes): The raw body.

    Returns:
        Dict[str, Tuple[str, bytes]]: Field name to (part media type, content).

    Raises:
        ValueError: The body is not multipart form data.
    """
    if (
        not content_type.lower().startswith("multipart/form-data")
        or BOUNDARY_MARKER not in content_type
    ):
        raise ValueError("expected multipart/form-data")
    message = BytesParser(policy=HTTP).parsebytes(
        b"Content-Type: " + content_type.encode() + b"\r\n\r\n" + body
    )
    if not message.is_multipart():
        raise ValueError("no parts")
    fields: dict[str, tuple[str, bytes]] = {}
    for part in message.iter_parts():
        name = part.get_param("name", header="content-disposition")
        if name:
            payload = part.get_payload(decode=True)
            fields[str(name)] = (
                part.get_content_type(),
                payload if isinstance(payload, bytes) else b"",
            )
    return fields


class SpeechHandler(SidecarRequestHandler):
    """Answers `/v1/audio/transcriptions` and `/health`."""

    transcriber: Transcriber = StandInTranscriber()
    _body_consumed: bool = False
    protocol_version = "HTTP/1.1"

    def log_message(self, format: str, *args: object) -> None:  # noqa: A002
        """Stays quiet: the daemon's log is launchd's, and audio never goes into it."""

    def _send(self, status: int, payload: dict[str, object]) -> None:
        data = json.dumps(payload).encode()
        # Only the answer is left: the next request is admitted while this one's rest is dropped.
        if isinstance(self.server, SidecarHTTPServer):
            self.server.answering()
        self.send_response(status)
        self.send_header("Content-Type", "application/json")
        self.send_header("Content-Length", str(len(data)))
        self.send_header("Connection", "close")
        self.end_headers()
        self.wfile.write(data)
        self.close_connection = True
        # An error answer may leave the body unread, and closing on it resets the connection.
        if status != HTTPStatus.OK and not self._body_consumed:
            discard_unread(self.connection, self.rfile)

    def do_GET(self) -> None:  # noqa: N802 - base name
        """Answers the health check."""
        if self.path == HEALTH_PATH:
            self._send(200, {"status": "ok", "model": MODEL, "device": "cpu"})
        else:
            self._send(404, {"error": "not found"})

    def _upload(self) -> bytes | None:
        """Read one bounded, fixed-length upload."""
        if (
            self.headers.get("Transfer-Encoding") is not None
            or len(self.headers.get_all("Content-Length", [])) > 1
        ):
            self._send(400, {"error": "ambiguous upload length"})
            return None
        try:
            length = int(self.headers.get("Content-Length", ""))
        except ValueError:
            self._send(411, {"error": "Content-Length is required"})
            return None
        if length < 0 or length > MAX_UPLOAD_BYTES:
            self._send(413, {"error": "recording too large"})
            return None
        body = self.rfile.read(length)
        self._body_consumed = True
        if len(body) != length:
            self._send(400, {"error": "incomplete upload"})
            return None
        return body

    def _refuse_form(self, missing: list[str]) -> None:
        """Answers the SC11 "missing form" contract: 422 and a FastAPI-style detail list."""
        self._send(
            422,
            {
                "detail": [
                    {"loc": ["body", name], "type": "missing", "msg": "Field required"}
                    for name in missing
                ]
            },
        )

    def _recording(self) -> tuple[str, bytes, str] | None:
        """Reads and checks the upload; answers the refusal itself and returns None when refused."""
        body = self._upload()
        if body is None:
            return None
        try:
            fields = parse_multipart(self.headers.get("Content-Type", ""), body)
        except ValueError:
            self._refuse_form([FILE_FIELD, "model"])
            return None
        if FILE_FIELD not in fields:
            self._refuse_form([FILE_FIELD])
            return None
        media, audio = fields[FILE_FIELD]
        if not audio:
            self._send(415, {"detail": UNDECODABLE_DETAIL})
            return None
        prompt = fields.get(PROMPT_FIELD, ("", b""))[1].decode("utf-8", "replace").strip()
        return media, audio, prompt

    def do_POST(self) -> None:  # noqa: N802 - base name
        """Transcribes one recording."""
        if self.path != TRANSCRIPTIONS_PATH:
            self._send(404, {"error": "not found"})
            return
        recording = self._recording()
        if recording is None:
            return
        media, audio, prompt = recording
        try:
            text = (
                self.transcriber.transcribe(audio, media, prompt=prompt)
                if prompt
                else self.transcriber.transcribe(audio, media)
            )
        except SpeechUndecodable:
            self._send(415, {"detail": UNDECODABLE_DETAIL})
            return
        except SpeechUnavailable as exc:
            self._send(503, {"error": f"{SIDECAR_UNAVAILABLE}: {exc}"})
            return
        except Exception as exc:  # noqa: BLE001 - a decoder failure must not take the daemon down (C4)
            self._send(503, {"error": f"{SIDECAR_UNAVAILABLE}: transcription failed: {exc}"})
            return
        self._send(200, {"text": text})


def make_server(
    transcriber: Transcriber, host: str = LOOPBACK, port: int = PORT
) -> ThreadingHTTPServer:
    """Builds the server, bound to loopback only (C2).

    Args:
        transcriber (Transcriber): The speech model.
        host (str): Must be a loopback address.
        port (int): The port; 0 picks a free one.

    Returns:
        ThreadingHTTPServer: The unstarted server.

    Raises:
        ValueError: The address is not loopback.
    """
    if host != LOOPBACK:
        raise ValueError(f"the speech server listens on {LOOPBACK} only, not {host!r}")
    handler = type("BoundSpeechHandler", (SpeechHandler,), {"transcriber": transcriber})
    return SidecarHTTPServer((host, port), handler)


def launchd_plist(
    python: str,
    model_dir: str,
    log_dir: str,
    memory_limit_bytes: int = DEFAULT_MEMORY_LIMIT_BYTES,
) -> bytes:
    """The LaunchDaemon of the speech server, run by the role account (M1).

    Args:
        python (str): The packed runtime's interpreter (an absolute path).
        model_dir (str): Where the speech model is kept (the node's data folder).
        log_dir (str): The daemon's log folder.
        memory_limit_bytes (int): The memory cap from the registry's platform entry (C3).

    Returns:
        bytes: The property list.

    Raises:
        ValueError: A path is not absolute, or the limit is not positive.
    """
    for path in (python, model_dir, log_dir):
        if not path.startswith("/"):
            raise ValueError(f"launchd needs absolute paths, got {path!r}")
    if memory_limit_bytes <= 0:
        raise ValueError("the memory limit must be positive")
    return plistlib.dumps(
        {
            "Label": LAUNCHD_LABEL,
            "UserName": ROLE_ACCOUNT,
            "ProgramArguments": [
                python,
                "-I",
                "-m",
                "dreamference.chat.speech_native",
                "--model-dir",
                model_dir,
                footprint_watchdog.LIMIT_OPTION,
                str(memory_limit_bytes),
            ],
            "RunAtLoad": True,
            "KeepAlive": True,
            "ThrottleInterval": THROTTLE_SECONDS,
            "ProcessType": "Background",
            "HardResourceLimits": {"ResidentSetSize": memory_limit_bytes},
            "SoftResourceLimits": {"ResidentSetSize": memory_limit_bytes},
            "StandardOutPath": f"{log_dir}/speech.log",
            "StandardErrorPath": f"{log_dir}/speech.log",
        }
    )


def main(argv: list[str]) -> int:
    """Runs the server until stopped.

    Args:
        argv (List[str]): `--model-dir DIR`, `--port N`, `--memory-limit-bytes N`.

    Returns:
        int: The exit status.
    """
    options = dict(zip(argv[::2], argv[1::2], strict=False))
    port = int(options.get("--port", PORT))
    model_dir = options.get("--model-dir")
    if model_dir and not Path(model_dir).is_absolute():
        sys.stderr.write("--model-dir must be an absolute path\n")
        return 2
    given = options.get(footprint_watchdog.LIMIT_OPTION)
    if given is None:
        from dreamference.chat import mac_sidecars

        cap = mac_sidecars.unstated_cap(mac_sidecars.SPEECH)
    else:
        cap = int(given)
    footprint_watchdog.start(cap)
    server = make_server(FasterWhisper(model_dir=model_dir), port=port)
    try:
        server.serve_forever()
    except KeyboardInterrupt:
        pass
    finally:
        server.server_close()
    return 0


if __name__ == "__main__":
    raise SystemExit(main(sys.argv[1:]))
