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

import base64
import binascii
import io
import json
import math
import sys
from http.server import BaseHTTPRequestHandler, ThreadingHTTPServer
from pathlib import Path
from typing import Any, Final, Protocol

DEFAULT_HOST: Final[str] = "127.0.0.1"
DEFAULT_PORT: Final[int] = 9100
MAX_BODY_BYTES: Final[int] = 64 * 1024 * 1024
MAX_INPUTS: Final[int] = 64
IMAGE_SIZE: Final[int] = 224
TEXT_LENGTH: Final[int] = 64
MODALITIES: Final[tuple[str, ...]] = ("text", "image")
CPU_PROVIDER: Final[str] = "CPUExecutionProvider"
DATA_URI_PREFIX: Final[str] = "data:"


class EmbedderError(ValueError):
    """A request the embedder refuses; the message goes back in a 400."""


class SiglipBackend(Protocol):
    """Turns texts or image bytes into vectors."""

    model_id: str

    def embed_texts(self, texts: list[str]) -> list[list[float]]:
        """One unit-length vector per text, in order."""

    def embed_images(self, images: list[bytes]) -> list[list[float]]:
        """One unit-length vector per image, in order."""


def normalize(vector: list[float]) -> list[float]:
    """Scales a vector to unit length; a zero vector stays zero.

    Args:
        vector (List[float]): The raw embedding.

    Returns:
        List[float]: The unit vector.
    """
    norm = math.sqrt(sum(x * x for x in vector))
    return [x / norm for x in vector] if norm else [0.0 for _ in vector]


def decode_data_uri(uri: str) -> bytes:
    """Reads the bytes of a base64 `data:` URI.

    Args:
        uri (str): E.g. ``data:image/jpeg;base64,...``.

    Returns:
        bytes: The payload.

    Raises:
        EmbedderError: When the input is not a base64 data URI.
    """
    if not uri.startswith(DATA_URI_PREFIX) or "," not in uri:
        raise EmbedderError("image inputs must be base64 data URIs")
    header, _, body = uri.partition(",")
    if ";base64" not in header:
        raise EmbedderError("image inputs must be base64 data URIs")
    try:
        return base64.b64decode(body, validate=True)
    except (binascii.Error, ValueError) as error:
        raise EmbedderError("image input is not valid base64") from error


def preprocess_image(data: bytes) -> Any:
    """Decodes, resizes to 224 x 224 and scales to [-1, 1], channels first (SigLIP's recipe).

    Args:
        data (bytes): An encoded image.

    Returns:
        Any: A float32 array of shape (3, 224, 224).

    Raises:
        EmbedderError: When the bytes are not an image.
    """
    import numpy as np  # noqa: PLC0415 - only the node's embedder needs it
    from PIL import Image  # noqa: PLC0415

    try:
        image = Image.open(io.BytesIO(data)).convert("RGB").resize((IMAGE_SIZE, IMAGE_SIZE), Image.BICUBIC)
    except Exception as error:  # noqa: BLE001 - PIL raises many types for a bad file
        raise EmbedderError("input is not a decodable image") from error
    array = np.asarray(image, dtype=np.float32) / 255.0
    return ((array - 0.5) / 0.5).transpose(2, 0, 1)


class OnnxSiglipBackend:
    """The real backend: a text and a vision ONNX model on the CPU, plus a tokenizer."""

    def __init__(self, text_session: Any, vision_session: Any, tokenizer: Any, model_id: str):
        """Stores the loaded parts.

        Args:
            text_session (Any): An ONNX Runtime session of the text tower.
            vision_session (Any): An ONNX Runtime session of the vision tower.
            tokenizer (Any): Has ``encode(text) -> list[int]``; padded here to 64 ids.
            model_id (str): The name echoed in responses.
        """
        self.text_session = text_session
        self.vision_session = vision_session
        self.tokenizer = tokenizer
        self.model_id = model_id

    @classmethod
    def load(cls, text_model: str, vision_model: str, tokenizer_json: str, model_id: str) -> "OnnxSiglipBackend":
        """Opens the model files with the CPU provider only.

        Args:
            text_model (str): Path of the text tower ``.onnx``.
            vision_model (str): Path of the vision tower ``.onnx``.
            tokenizer_json (str): Path of the tokenizer's ``tokenizer.json``.
            model_id (str): The name echoed in responses.

        Returns:
            OnnxSiglipBackend: Ready to embed.
        """
        import onnxruntime  # noqa: PLC0415 - installed on the node, not everywhere
        from tokenizers import Tokenizer  # noqa: PLC0415

        providers = [CPU_PROVIDER]
        tokenizer = Tokenizer.from_file(tokenizer_json)
        return cls(
            onnxruntime.InferenceSession(text_model, providers=providers),
            onnxruntime.InferenceSession(vision_model, providers=providers),
            _TokenizerAdapter(tokenizer),
            model_id,
        )

    def _ids(self, text: str) -> list[int]:
        """Token ids of one text, cut or padded to the model's length."""
        ids = list(self.tokenizer.encode(text.lower()))[:TEXT_LENGTH]
        return ids + [1] * (TEXT_LENGTH - len(ids))

    def embed_texts(self, texts: list[str]) -> list[list[float]]:
        """Embeds texts through the text tower."""
        import numpy as np  # noqa: PLC0415

        batch = np.asarray([self._ids(t) for t in texts], dtype=np.int64)
        name = self.text_session.get_inputs()[0].name
        out = self.text_session.run(None, {name: batch})[0]
        return [normalize([float(x) for x in row]) for row in out]

    def embed_images(self, images: list[bytes]) -> list[list[float]]:
        """Embeds images through the vision tower."""
        import numpy as np  # noqa: PLC0415

        batch = np.stack([preprocess_image(i) for i in images]).astype(np.float32)
        name = self.vision_session.get_inputs()[0].name
        out = self.vision_session.run(None, {name: batch})[0]
        return [normalize([float(x) for x in row]) for row in out]


class _TokenizerAdapter:
    """Gives a `tokenizers.Tokenizer` the ``encode -> ids`` shape the backend expects."""

    def __init__(self, tokenizer: Any):
        self.tokenizer = tokenizer

    def encode(self, text: str) -> list[int]:
        """Token ids of the text."""
        return list(self.tokenizer.encode(text).ids)


class StubSiglipBackend:
    """A deterministic stand-in (for tests and for a node without the model files)."""

    model_id = "stub-siglip"
    DIM: Final[int] = 8

    def _vector(self, seed: bytes) -> list[float]:
        """A fixed unit vector derived from the bytes."""
        import hashlib  # noqa: PLC0415

        digest = hashlib.sha256(seed).digest()
        return normalize([digest[i] - 127.5 for i in range(self.DIM)])

    def embed_texts(self, texts: list[str]) -> list[list[float]]:
        """One vector per text."""
        return [self._vector(t.encode()) for t in texts]

    def embed_images(self, images: list[bytes]) -> list[list[float]]:
        """One vector per image."""
        return [self._vector(i) for i in images]


def embeddings_response(backend: SiglipBackend, payload: Any) -> dict[str, Any]:
    """Answers one `/embeddings` request body, in Infinity's response shape.

    Args:
        backend (SiglipBackend): The embedder.
        payload (Any): The decoded JSON body.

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
    if modality == "text":
        vectors = backend.embed_texts(inputs)
    else:
        vectors = backend.embed_images([decode_data_uri(i) for i in inputs])
    return {
        "object": "list",
        "model": backend.model_id,
        "data": [{"object": "embedding", "index": n, "embedding": v} for n, v in enumerate(vectors)],
    }


def make_handler(backend: SiglipBackend) -> type[BaseHTTPRequestHandler]:
    """Builds the request handler class bound to a backend.

    Args:
        backend (SiglipBackend): The embedder.

    Returns:
        type[BaseHTTPRequestHandler]: For `ThreadingHTTPServer`.
    """

    class Handler(BaseHTTPRequestHandler):
        """`GET /health`, `POST /embeddings`."""

        def log_message(self, format: str, *args: Any) -> None:  # noqa: A002 - base signature
            """Stays quiet: request lines are not logged."""

        def _send(self, status: int, body: dict[str, Any]) -> None:
            raw = json.dumps(body).encode()
            self.send_response(status)
            self.send_header("Content-Type", "application/json")
            self.send_header("Content-Length", str(len(raw)))
            self.end_headers()
            self.wfile.write(raw)

        def do_GET(self) -> None:  # noqa: N802 - http.server's name
            """Health: the model id, so a status line can say what runs."""
            if self.path == "/health":
                self._send(200, {"status": "ok", "model": backend.model_id})
            else:
                self._send(404, {"error": "not found"})

        def do_POST(self) -> None:  # noqa: N802 - http.server's name
            """Embeddings."""
            if self.path != "/embeddings":
                self._send(404, {"error": "not found"})
                return
            try:
                length = int(self.headers.get("Content-Length", "0"))
            except ValueError:
                length = -1
            if length <= 0 or length > MAX_BODY_BYTES:
                self._send(413 if length > MAX_BODY_BYTES else 400, {"error": "bad body size"})
                return
            try:
                payload = json.loads(self.rfile.read(length))
                self._send(200, embeddings_response(backend, payload))
            except (EmbedderError, json.JSONDecodeError) as error:
                self._send(400, {"error": str(error)})
            except Exception:  # noqa: BLE001 - a model failure must not kill the daemon
                self._send(500, {"error": "embedding failed"})

    return Handler


def serve(backend: SiglipBackend, host: str = DEFAULT_HOST, port: int = DEFAULT_PORT) -> ThreadingHTTPServer:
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
    if host not in ("127.0.0.1", "::1", "localhost"):
        raise EmbedderError("the embedder listens on loopback only")
    return ThreadingHTTPServer((host, port), make_handler(backend))


def main(argv: list[str]) -> int:
    """Runs the embedder from a model folder until stopped (the LaunchDaemon's entry).

    Args:
        argv (list[str]): `--model-dir DIR` (holds `text.onnx`, `vision.onnx`, `tokenizer.json`),
            optional `--port N`.

    Returns:
        int: The exit status; 2 for a missing, relative or incomplete model folder.
    """
    options = dict(zip(argv[::2], argv[1::2], strict=False))
    model_dir = options.get("--model-dir", "")
    if not model_dir.startswith("/"):
        print("--model-dir must be an absolute path", file=sys.stderr)
        return 2
    folder = Path(model_dir)
    files = [folder / name for name in ("text.onnx", "vision.onnx", "tokenizer.json")]
    if not all(path.is_file() for path in files):
        print("the model folder lacks text.onnx, vision.onnx or tokenizer.json", file=sys.stderr)
        return 2
    backend = OnnxSiglipBackend.load(*(str(path) for path in files), model_id="siglip")
    server = serve(backend, DEFAULT_HOST, int(options.get("--port", DEFAULT_PORT)))
    try:
        server.serve_forever()
    except KeyboardInterrupt:
        pass
    finally:
        server.server_close()
    return 0


if __name__ == "__main__":
    raise SystemExit(main(sys.argv[1:]))
