"""The SigLIP embedder for the macOS node: ONNX Runtime on the CPU, behind the Linux node's interface.

Specified in specs/DREAMFERENCE_RAGON_NODE_SIDECARS.md §3 (row SC7). The image-search service
talks to its pre-filter through `POST /embeddings` with `{"input": [...], "modality": "text"|"image"}`
(`SiglipClient`); on Linux that is an Infinity container, on Apple silicon this module answers the
same request natively, so the service is unchanged. Image inputs are `data:` URIs. Nothing here
uses a GPU: the session is pinned to the CPU provider so the engine keeps the unified memory.

The model and the tokenizer are injected (`SiglipBackend`), so the server and the request
handling run in tests with a stand-in; `OnnxSiglipBackend` loads the real files lazily, and
only on the node. The server binds loopback only and sends nothing out.
"""

import json
import os
import socket
import sys
import threading
from email.message import Message
from http.server import BaseHTTPRequestHandler, ThreadingHTTPServer
from io import BufferedIOBase
from pathlib import Path
from typing import Any, Final, cast

from dreamference.chat import footprint_watchdog
from dreamference.chat.sidecar_http_server import SidecarHTTPServer, discard_unread
from dreamference.chat.sidecar_request_handler import SidecarRequestHandler
from dreamference.chat.siglip_backend import SiglipBackend
from dreamference.chat.siglip_embedder_error import EmbedderError
from dreamference.chat.siglip_onnx_backend import CPU_PROVIDER, OnnxSiglipBackend
from dreamference.chat.siglip_preprocess import decode_data_uri, normalize, preprocess_image
from dreamference.chat.siglip_stub_backend import StubSiglipBackend

__all__ = [
    "CPU_PROVIDER",
    "EmbedderError",
    "OnnxSiglipBackend",
    "SiglipBackend",
    "StubSiglipBackend",
    "decode_data_uri",
    "embeddings_response",
    "make_handler",
    "normalize",
    "preprocess_image",
    "serve",
]

DEFAULT_HOST: Final[str] = "127.0.0.1"
IPV6_LOOPBACK: Final[str] = "::1"
DEFAULT_PORT: Final[int] = 9100
IMAGE_SEARCH_OPTION: Final[str] = "--image-search-port"
# The shipped names (ragon-rs/image-search/model.json) first, then the older short names.
MODEL_FILE_NAMES: Final[tuple[tuple[str, ...], ...]] = (
    ("text_model.onnx", "text.onnx"),
    ("vision_model.onnx", "vision.onnx"),
    ("tokenizer.json",),
)
MAX_BODY_BYTES: Final[int] = 64 * 1024 * 1024
MAX_TEXT_CHARS: Final[int] = 16_384
MAX_INPUTS: Final[int] = 64
MODALITIES: Final[tuple[str, ...]] = ("text", "image")
TEXT_MODALITY: Final[str] = "text"
HEALTH_PATH: Final[str] = "/health"
EMBEDDINGS_PATH: Final[str] = "/embeddings"


def embeddings_response(backend: SiglipBackend, payload: object) -> dict[str, Any]:
    """Answers one `/embeddings` request body, in Infinity's response shape.

    Args:
        backend (SiglipBackend): The embedder.
        payload (object): The decoded JSON body.

    Returns:
        Dict[str, Any]: ``{"object": "list", "model": ..., "data": [{"index", "embedding"}]}``.

    Raises:
        EmbedderError: For a malformed request.
    """
    if not isinstance(payload, dict):
        raise EmbedderError("the body must be a JSON object")
    inputs = payload.get("input")
    if isinstance(inputs, str):
        inputs = [inputs]
    if not isinstance(inputs, list) or not inputs or not all(isinstance(i, str) for i in inputs):
        raise EmbedderError("input must be a non-empty list of strings")
    if len(inputs) > MAX_INPUTS:
        raise EmbedderError(f"at most {MAX_INPUTS} inputs per request")
    modality = payload.get("modality", "text")
    if modality not in MODALITIES:
        raise EmbedderError("modality must be text or image")
    if modality == TEXT_MODALITY:
        if any(len(text) > MAX_TEXT_CHARS for text in inputs):
            raise EmbedderError("text exceeds the input limit")
        vectors = backend.embed_texts(inputs)
    else:
        vectors = backend.embed_images([decode_data_uri(i) for i in inputs])
    return {
        "object": "list",
        "model": backend.model_id,
        "data": [
            {"object": "embedding", "index": n, "embedding": v} for n, v in enumerate(vectors)
        ],
    }


def content_length(headers: Message) -> int:
    """Returns the declared body length, -1 when the header is not a number."""
    if (
        headers.get("Transfer-Encoding") is not None
        or len(headers.get_all("Content-Length", [])) != 1
    ):
        return -1
    try:
        return int(headers.get("Content-Length", "0"))
    except ValueError:
        return -1


def _read_payload(stream: BufferedIOBase, length: int) -> object:
    raw = stream.read(length)
    if len(raw) != length:
        raise EmbedderError("incomplete body")
    return json.loads(raw)


def make_handler(backend: SiglipBackend) -> type[BaseHTTPRequestHandler]:
    """Builds the request handler class bound to a backend.

    Args:
        backend (SiglipBackend): The embedder.

    Returns:
        type[BaseHTTPRequestHandler]: For `ThreadingHTTPServer`.
    """

    class Handler(SidecarRequestHandler):
        """`GET /health`, `POST /embeddings`."""

        def log_message(self, format: str, *args: object) -> None:  # noqa: A002 - base signature
            """Stays quiet: request lines are not logged."""

        def _send(self, status: int, body: dict[str, Any]) -> None:
            raw = json.dumps(body).encode()
            cast("SidecarHTTPServer", self.server).answering()
            self.send_response(status)
            self.send_header("Content-Type", "application/json")
            self.send_header("Content-Length", str(len(raw)))
            self.end_headers()
            self.wfile.write(raw)

        def do_GET(self) -> None:  # noqa: N802 - base name
            """Health: the model id, so a status line can say what runs."""
            if self.path == HEALTH_PATH:
                self._send(200, {"status": "ok", "model": backend.model_id})
            else:
                self._send(404, {"error": "not found"})

        def do_POST(self) -> None:  # noqa: N802 - base name
            """Embeddings."""
            if self.path != EMBEDDINGS_PATH:
                self._send(404, {"error": "not found"})
                discard_unread(self.connection, self.rfile)
                return
            length = content_length(self.headers)
            if length <= 0 or length > MAX_BODY_BYTES:
                self._send(413 if length > MAX_BODY_BYTES else 400, {"error": "bad body size"})
                discard_unread(self.connection, self.rfile)
                return
            try:
                payload = _read_payload(self.rfile, length)
                self._send(200, embeddings_response(backend, payload))
            except (EmbedderError, ValueError, RecursionError) as error:
                self._send(400, {"error": str(error)})
            except Exception:  # noqa: BLE001 - a model failure must not kill the daemon
                self._send(500, {"error": "embedding failed"})

    return Handler


def serve(
    backend: SiglipBackend, host: str = DEFAULT_HOST, port: int = DEFAULT_PORT
) -> ThreadingHTTPServer:
    """Creates the server (not yet serving); refuses a non-loopback host.

    Args:
        backend (SiglipBackend): The embedder.
        host (str): Bind address; loopback only.
        port (int): Bind port; 0 picks a free one.

    Returns:
        ThreadingHTTPServer: Call ``serve_forever()`` on it.

    Raises:
        EmbedderError: When the host is not loopback.
    """
    if host not in (DEFAULT_HOST, IPV6_LOOPBACK, "localhost"):
        raise EmbedderError("the embedder listens on loopback only")
    if host == IPV6_LOOPBACK:
        server_cls: type[SidecarHTTPServer] = type(
            "_IPv6SidecarHTTPServer", (SidecarHTTPServer,), {"address_family": socket.AF_INET6}
        )
        return server_cls((host, port), make_handler(backend))
    return SidecarHTTPServer((host, port), make_handler(backend))


def _first_file(folder: Path, names: tuple[str, ...]) -> Path:
    """The first of `names` present in `folder` (the shipped name first), else the first name."""
    return next((folder / n for n in names if (folder / n).is_file()), folder / names[0])


def model_files(folder: Path) -> list[Path]:
    """The shipped or legacy model paths, including any that are still missing."""
    return [_first_file(folder, names) for names in MODEL_FILE_NAMES]


def main(argv: list[str]) -> int:
    """Runs the embedder from a model folder until stopped (the LaunchDaemon's entry).

    Args:
        argv (list[str]): `--model-dir DIR` (holds `text_model.onnx`, `vision_model.onnx`,
            `tokenizer.json`), optional `--port N`, optional `--image-search-port N` (also runs the
            image-search service there).

    Returns:
        int: The exit status; 2 for a missing, relative or incomplete model folder.
    """
    options = dict(zip(argv[::2], argv[1::2], strict=False))
    model_dir = options.get("--model-dir", "")
    if not model_dir or not Path(model_dir).is_absolute():
        sys.stderr.write("--model-dir must be an absolute path\n")
        return 2
    folder = Path(model_dir)
    files = model_files(folder)
    if not all(path.is_file() for path in files):
        sys.stderr.write(
            "the model folder lacks text_model.onnx, vision_model.onnx or tokenizer.json\n"
        )
        return 2
    given = options.get(footprint_watchdog.LIMIT_OPTION)
    if given is None:
        from dreamference.chat import mac_sidecars

        cap = mac_sidecars.unstated_cap(mac_sidecars.IMAGES)
    else:
        cap = int(given)
    footprint_watchdog.start(cap)
    backend = OnnxSiglipBackend.load(str(files[0]), str(files[1]), str(files[2]), "siglip")
    server = serve(backend, DEFAULT_HOST, int(options.get("--port", DEFAULT_PORT)))
    if IMAGE_SEARCH_OPTION in options:
        # One LaunchDaemon, two ports: the embedder runs beside the 8768 service it feeds.
        from dreamference.chat import image_search_service

        def embed() -> None:
            try:
                server.serve_forever()
            finally:  # a return or a raise alike: exit so launchd restarts the whole daemon
                os._exit(1)

        threading.Thread(target=embed, daemon=True).start()
        interrupted = False
        try:
            image_search_service.serve(int(options[IMAGE_SEARCH_OPTION]))
        except KeyboardInterrupt:
            interrupted = True
        except OSError as error:
            sys.stderr.write(f"{error}\n")
            sys.stderr.flush()
        finally:
            server.server_close()
            if not interrupted:  # the 8768 service ended or raised: take the embedder down too
                os._exit(1)
        return 0
    try:
        server.serve_forever()
    except KeyboardInterrupt:
        pass
    finally:
        server.server_close()
    return 0


if __name__ == "__main__":
    raise SystemExit(main(sys.argv[1:]))
