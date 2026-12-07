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
import tempfile
from email.parser import BytesParser
from email.policy import HTTP
from http.server import BaseHTTPRequestHandler, ThreadingHTTPServer
from pathlib import Path
from typing import Final, Protocol

LOOPBACK: Final[str] = "127.0.0.1"
PORT: Final[int] = 8100
MODEL: Final[str] = "Systran/faster-whisper-small"
LAUNCHD_LABEL: Final[str] = "ai.dreamference.ragon.speech"
ROLE_ACCOUNT: Final[str] = "_ragon"
# The memory cap (C3, M1): faster-whisper small on the CPU needs about 1 GiB; the registry's
# platform entry may override it when the plist is built.
DEFAULT_MEMORY_LIMIT_BYTES: Final[int] = 2 * 1024**3
MAX_UPLOAD_BYTES: Final[int] = 100 * 1024 * 1024
SIDECAR_UNAVAILABLE: Final[str] = "not available on this node"


class SpeechUnavailable(RuntimeError):
    """The speech model cannot run here; the message says why."""


class Transcriber(Protocol):
    """Turns recorded audio into text."""

    def transcribe(self, audio: bytes, media: str) -> str:
        """Transcribes one recording.

        Args:
            audio (bytes): The recording as sent.
            media (str): Its media type.

        Returns:
            str: The text.
        """
        ...


class StandInTranscriber:
    """Answers a fixed sentence, or the recording's size; for tests and conformance runs."""

    def __init__(self, text: str | None = None) -> None:
        self.text = text

    def transcribe(self, audio: bytes, media: str) -> str:
        """Returns the fixed text, or a description of the recording when none was set.

        Args:
            audio (bytes): The recording.
            media (str): Its media type.

        Returns:
            str: The text.
        """
        return self.text if self.text is not None else f"stand-in {media} {len(audio)}"


class FasterWhisper:
    """faster-whisper on the CPU (int8), loaded on first use so the server starts at once."""

    def __init__(self, model: str = MODEL, model_dir: str | None = None) -> None:
        self.model_name = model
        self.model_dir = model_dir
        self._model: object | None = None

    def transcribe(self, audio: bytes, media: str) -> str:
        """Transcribes on the CPU.

        Args:
            audio (bytes): The recording.
            media (str): Its media type (the decoder sniffs the container, so it is unused).

        Returns:
            str: The text.

        Raises:
            SpeechUnavailable: faster-whisper is not in the runtime, or the model is absent.
        """
        if self._model is None:
            try:
                from faster_whisper import WhisperModel  # type: ignore[import-not-found]
            except ImportError as exc:
                raise SpeechUnavailable("faster-whisper is not installed in the node runtime") from exc
            try:
                self._model = WhisperModel(
                    self.model_name, device="cpu", compute_type="int8", download_root=self.model_dir
                )
            except Exception as exc:  # the library raises its own types for a missing model
                raise SpeechUnavailable(f"the speech model could not be loaded: {exc}") from exc
        with tempfile.NamedTemporaryFile(suffix=".audio") as handle:
            handle.write(audio)
            handle.flush()
            segments, _ = self._model.transcribe(handle.name)  # type: ignore[attr-defined]
            return " ".join(segment.text.strip() for segment in segments).strip()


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
    if not content_type.lower().startswith("multipart/form-data") or "boundary=" not in content_type:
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
            fields[str(name)] = (part.get_content_type(), part.get_payload(decode=True) or b"")
    return fields


class SpeechHandler(BaseHTTPRequestHandler):
    """Answers `/v1/audio/transcriptions` and `/health`."""

    transcriber: Transcriber = StandInTranscriber()
    protocol_version = "HTTP/1.1"

    def log_message(self, format: str, *args: object) -> None:  # noqa: A002
        """Stays quiet: the daemon's log is launchd's, and audio never goes into it."""

    def _send(self, status: int, payload: dict[str, object]) -> None:
        data = json.dumps(payload).encode()
        self.send_response(status)
        self.send_header("Content-Type", "application/json")
        self.send_header("Content-Length", str(len(data)))
        self.send_header("Connection", "close")
        self.end_headers()
        self.wfile.write(data)
        self.close_connection = True

    def do_GET(self) -> None:  # noqa: N802
        """Answers the health check."""
        if self.path == "/health":
            self._send(200, {"status": "ok", "model": MODEL, "device": "cpu"})
        else:
            self._send(404, {"error": "not found"})

    def do_POST(self) -> None:  # noqa: N802
        """Transcribes one recording."""
        if self.path != "/v1/audio/transcriptions":
            self._send(404, {"error": "not found"})
            return
        try:
            length = int(self.headers.get("Content-Length", ""))
        except ValueError:
            self._send(411, {"error": "Content-Length is required"})
            return
        if length < 0 or length > MAX_UPLOAD_BYTES:
            self._send(413, {"error": "recording too large"})
            return
        body = self.rfile.read(length)
        try:
            fields = parse_multipart(self.headers.get("Content-Type", ""), body)
        except ValueError as exc:
            self._send(400, {"error": str(exc)})
            return
        if "file" not in fields:
            self._send(400, {"error": "no file part"})
            return
        media, audio = fields["file"]
        if not audio:
            self._send(400, {"error": "empty recording"})
            return
        try:
            text = self.transcriber.transcribe(audio, media)
        except SpeechUnavailable as exc:
            self._send(503, {"error": f"{SIDECAR_UNAVAILABLE}: {exc}"})
            return
        except Exception as exc:  # a decoder failure must not take the daemon down (C4)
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
    server = ThreadingHTTPServer((host, port), handler)
    server.daemon_threads = True
    return server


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
            "ProgramArguments": [python, "-I", "-m", "dreamference.chat.speech_native", "--model-dir", model_dir],
            "RunAtLoad": True,
            "KeepAlive": True,
            "ThrottleInterval": 10,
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
        argv (List[str]): `--model-dir DIR`, `--port N`.

    Returns:
        int: The exit status.
    """
    options = dict(zip(argv[::2], argv[1::2]))
    port = int(options.get("--port", PORT))
    model_dir = options.get("--model-dir")
    if model_dir and not Path(model_dir).is_absolute():
        print("--model-dir must be an absolute path", file=sys.stderr)
        return 2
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
