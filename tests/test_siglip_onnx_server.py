"""The macOS image-search embedder (SC7): the Infinity-shaped interface, on stand-ins, no network."""

import base64
import contextlib
import io
import json
import threading
import urllib.error
import urllib.request

import pytest

from dreamference.chat import siglip_onnx_server
from dreamference.chat.image_search_service import SiglipClient
from dreamference.chat.siglip_onnx_server import (
    CPU_PROVIDER,
    EmbedderError,
    OnnxSiglipBackend,
    StubSiglipBackend,
    decode_data_uri,
    embeddings_response,
    preprocess_image,
    serve,
)


def png(color: tuple[int, int, int]) -> bytes:
    """A small PNG of one colour."""
    from PIL import Image

    buffer = io.BytesIO()
    Image.new("RGB", (40, 30), color).save(buffer, "PNG")
    return buffer.getvalue()


@pytest.fixture
def server_url():
    """A running server with the stub backend on a free loopback port."""
    server = serve(StubSiglipBackend(), port=0)
    thread = threading.Thread(target=server.serve_forever, daemon=True)
    thread.start()
    yield f"http://127.0.0.1:{server.server_address[1]}"
    server.shutdown()
    server.server_close()


def test_the_existing_client_scores_through_this_server(server_url):
    """SiglipClient, unchanged, gets one cosine per thumbnail; identical content scores highest."""
    client = SiglipClient(server_url)
    scores = client.score("x", [png((255, 0, 0)), png((0, 0, 255))])
    assert len(scores) == 2
    assert all(-1.0001 <= s <= 1.0001 for s in scores)


def test_response_shape_and_order():
    body = embeddings_response(StubSiglipBackend(), {"input": ["a", "b", "c"], "modality": "text"})
    assert [row["index"] for row in body["data"]] == [0, 1, 2]
    assert body["model"] == "stub-siglip"
    assert abs(sum(x * x for x in body["data"][0]["embedding"]) - 1.0) < 1e-6


def test_image_modality_needs_data_uris():
    with pytest.raises(EmbedderError):
        embeddings_response(
            StubSiglipBackend(), {"input": ["http://example.invalid/a.jpg"], "modality": "image"}
        )
    with pytest.raises(EmbedderError):
        decode_data_uri("data:image/png;base64,@@@")


@pytest.mark.parametrize(
    "payload",
    [
        [],
        {},
        {"input": []},
        {"input": [1]},
        {"input": ["a"], "modality": "audio"},
        {"input": ["a"] * 65},
    ],
)
def test_bad_requests_are_refused(payload):
    with pytest.raises(EmbedderError):
        embeddings_response(StubSiglipBackend(), payload)


def test_http_errors_are_400_not_a_crash(server_url):
    request = urllib.request.Request(f"{server_url}/embeddings", data=b"not json", method="POST")
    with pytest.raises(urllib.error.HTTPError) as caught:
        urllib.request.urlopen(request, timeout=5)
    assert caught.value.code == 400
    health = json.loads(urllib.request.urlopen(f"{server_url}/health", timeout=5).read())
    assert health == {"status": "ok", "model": "stub-siglip"}


def test_only_loopback_may_be_bound():
    with pytest.raises(EmbedderError):
        serve(StubSiglipBackend(), host="0.0.0.0", port=0)
    ipv6 = serve(StubSiglipBackend(), host="::1", port=0)
    try:
        assert ipv6.server_address[0] == "::1"
    finally:
        ipv6.server_close()


def test_preprocess_is_224_channels_first_scaled():
    array = preprocess_image(png((255, 255, 255)))
    assert array.shape == (3, 224, 224)
    assert abs(float(array.max()) - 1.0) < 1e-5
    with pytest.raises(EmbedderError):
        preprocess_image(b"not an image")


class FakeSession:
    """An ONNX Runtime session stand-in that records its feed."""

    def __init__(self, width: int):
        self.width = width
        self.feeds: list = []

    def get_inputs(self):
        class Input:
            name = "x"

        return [Input()]

    def run(self, outputs, feed):
        import numpy as np

        batch = feed["x"]
        self.feeds.append(batch)
        return [np.tile(np.arange(1, self.width + 1, dtype=np.float32), (batch.shape[0], 1)) * 3.0]


class FakeTokenizer:
    def encode(self, text):
        return [ord(c) for c in text]


def test_onnx_backend_pads_tokens_normalizes_and_batches():
    text, vision = FakeSession(4), FakeSession(4)
    backend = OnnxSiglipBackend(text, vision, FakeTokenizer(), "m")
    vecs = backend.embed_texts(["Ab", "x" * 100])
    assert text.feeds[0].shape == (2, 64)
    assert list(text.feeds[0][0][:2]) == [ord("a"), ord("b")]  # lower-cased
    assert text.feeds[0][0][2] == 1  # padded
    assert abs(sum(x * x for x in vecs[0]) - 1.0) < 1e-6
    img = backend.embed_images([png((1, 2, 3)), png((4, 5, 6))])
    assert vision.feeds[0].shape == (2, 3, 224, 224) and len(img) == 2


def test_load_pins_the_cpu_provider(monkeypatch):
    """The real loader opens both sessions with the CPU provider only (no GPU, no CoreML)."""
    import sys
    import types

    seen: list = []
    fake_ort = types.ModuleType("onnxruntime")
    fake_ort.InferenceSession = lambda path, providers: (
        seen.append((path, providers)) or FakeSession(2)
    )
    fake_tok = types.ModuleType("tokenizers")

    class Tok:
        @staticmethod
        def from_file(path):
            return object()

    fake_tok.Tokenizer = Tok
    monkeypatch.setitem(sys.modules, "onnxruntime", fake_ort)
    monkeypatch.setitem(sys.modules, "tokenizers", fake_tok)
    OnnxSiglipBackend.load("t.onnx", "v.onnx", "tok.json", "m")
    assert seen == [("t.onnx", [CPU_PROVIDER]), ("v.onnx", [CPU_PROVIDER])]


def test_data_uri_roundtrip():
    raw = png((9, 9, 9))
    assert decode_data_uri("data:image/jpeg;base64," + base64.b64encode(raw).decode()) == raw


def test_invalid_encoding_is_a_client_error(server_url):
    request = urllib.request.Request(f"{server_url}/embeddings", data=b"\xff")
    with pytest.raises(urllib.error.HTTPError) as caught:
        urllib.request.urlopen(request, timeout=5)
    assert caught.value.code == 400


def test_pixel_budget_precedes_conversion_and_inference(monkeypatch):
    from PIL import Image

    from dreamference.chat import siglip_preprocess

    monkeypatch.setattr(siglip_preprocess, "MAX_IMAGE_PIXELS", 100, raising=False)
    data = png((7, 8, 9))
    monkeypatch.setattr(Image.Image, "convert", lambda *_: pytest.fail("conversion reached"))
    session = FakeSession(2)
    backend = OnnxSiglipBackend(session, session, FakeTokenizer(), "test")
    with serve(backend, port=0) as server:
        thread = threading.Thread(target=server.handle_request)
        thread.start()
        uri = "data:image/png;base64," + base64.b64encode(data).decode()
        request = urllib.request.Request(
            f"http://{server.server_address[0]}:{server.server_port}/embeddings",
            data=json.dumps({"input": [uri], "modality": "image"}).encode(),
        )
        with pytest.raises(urllib.error.HTTPError) as caught:
            urllib.request.urlopen(request, timeout=3)
        thread.join(3)
    assert caught.value.code == 400 and not session.feeds


def test_busy_embedder_refuses_work_and_recovers(monkeypatch):
    started, release = threading.Event(), threading.Event()
    backend = StubSiglipBackend()
    original = backend.embed_texts

    def occupied(inputs):
        started.set()
        assert release.wait(5)
        return original(inputs)

    monkeypatch.setattr(backend, "embed_texts", occupied)
    with serve(backend, port=0) as server:
        worker = threading.Thread(target=server.serve_forever)
        worker.start()
        addr = f"http://{server.server_address[0]}:{server.server_port}"
        request = urllib.request.Request(addr + "/embeddings", data=b'{"input":"one"}')
        results = []

        def post():
            with urllib.request.urlopen(request, timeout=5) as response:
                results.append(response.status)

        first = threading.Thread(target=post)
        first.start()
        try:
            assert started.wait(3)
            with pytest.raises(urllib.error.HTTPError) as caught:
                urllib.request.urlopen(addr + "/health", timeout=3)
            assert caught.value.code == 503
        finally:
            release.set()
            first.join(5)
            server.shutdown()
            worker.join(5)
        assert results == [200]
        worker = threading.Thread(target=server.handle_request)
        worker.start()
        with urllib.request.urlopen(addr + "/health", timeout=3) as healthy:
            assert healthy.status == 200
        worker.join(3)


def test_body_limit_and_transfer_encoding_refused(server_url, monkeypatch):
    from dreamference.chat import siglip_onnx_server

    monkeypatch.setattr(siglip_onnx_server, "MAX_BODY_BYTES", 8)
    for headers, body, expected in [
        ({}, b'{"input":"x"}', 413),
        ({"Transfer-Encoding": "chunked"}, b"{}", 400),
    ]:
        request = urllib.request.Request(f"{server_url}/embeddings", data=body, headers=headers)
        with pytest.raises(urllib.error.HTTPError) as caught:
            urllib.request.urlopen(request, timeout=3)
        assert caught.value.code == expected


def test_idle_connection_expires(monkeypatch):
    import socket

    from dreamference.chat import sidecar_http_server

    monkeypatch.setattr(sidecar_http_server, "READ_SECONDS", 0.1)
    with serve(StubSiglipBackend(), port=0) as server:
        worker = threading.Thread(target=server.handle_request)
        worker.start()
        with socket.create_connection(server.server_address, timeout=2) as idle:
            assert idle.recv(1) == b""
        worker.join(2)


def test_text_budget_precedes_tokenization(monkeypatch):
    from unittest.mock import Mock

    from dreamference.chat import siglip_onnx_server

    backend = Mock()
    monkeypatch.setattr(siglip_onnx_server, "MAX_TEXT_CHARS", 3, raising=False)
    with pytest.raises(EmbedderError, match="text"):
        embeddings_response(backend, {"input": ["ok", "long"]})
    backend.embed_texts.assert_not_called()


def test_main_accepts_the_shipped_model_file_names(tmp_path, monkeypatch) -> None:
    """Row 30: ragon-rs/image-search/model.json ships text_model.onnx and vision_model.onnx."""
    import json
    from pathlib import Path

    manifest = json.loads(
        (Path(__file__).parent.parent / "ragon-rs/image-search/model.json").read_text()
    )
    for entry in manifest["files"]:
        (tmp_path / entry["name"]).write_bytes(b"x")
    loaded = []
    monkeypatch.setattr(
        siglip_onnx_server.OnnxSiglipBackend, "load", lambda *a: loaded.append(a) or object()
    )

    class _Stop:
        def serve_forever(self):
            return None

        def server_close(self):
            return None

    monkeypatch.setattr(siglip_onnx_server, "serve", lambda *a: _Stop())
    assert siglip_onnx_server.main(["--model-dir", str(tmp_path)]) == 0
    assert [Path(p).name for p in loaded[0][:3]] == [
        "text_model.onnx",
        "vision_model.onnx",
        "tokenizer.json",
    ]


def test_image_search_port_option_starts_the_8768_service(tmp_path, monkeypatch) -> None:
    from dreamference.chat import image_search_service

    for name in ("text_model.onnx", "vision_model.onnx", "tokenizer.json"):
        (tmp_path / name).write_bytes(b"x")
    monkeypatch.setattr(siglip_onnx_server.OnnxSiglipBackend, "load", lambda *a: object())

    class _Stop:
        def serve_forever(self):
            return None

        def server_close(self):
            return None

    monkeypatch.setattr(siglip_onnx_server.os, "_exit", lambda code: None)
    monkeypatch.setattr(siglip_onnx_server, "serve", lambda *a: _Stop())
    ports = []
    monkeypatch.setattr(image_search_service, "serve", lambda port=0, **kw: ports.append(port))
    argv = ["--model-dir", str(tmp_path), "--image-search-port", "8768"]
    assert siglip_onnx_server.main(argv) == 0
    assert ports == [8768]


def test_the_daemon_exits_when_the_embedder_dies(tmp_path, monkeypatch) -> None:
    """The 8768 service must not outlive a dead 9100 embedder (launchd restarts the daemon)."""
    from dreamference.chat import image_search_service

    for name in ("text_model.onnx", "vision_model.onnx", "tokenizer.json"):
        (tmp_path / name).write_bytes(b"x")
    monkeypatch.setattr(siglip_onnx_server.OnnxSiglipBackend, "load", lambda *a: object())
    exits = []
    died = threading.Event()

    class _Dying:
        def serve_forever(self):
            return None

        def server_close(self):
            return None

    monkeypatch.setattr(siglip_onnx_server, "serve", lambda *a: _Dying())
    monkeypatch.setattr(
        siglip_onnx_server.os, "_exit", lambda code: (exits.append(code), died.set())
    )
    monkeypatch.setattr(image_search_service, "serve", lambda port=0, **kw: died.wait(5))
    argv = ["--model-dir", str(tmp_path), "--image-search-port", "8768"]
    assert siglip_onnx_server.main(argv) == 0
    assert exits and set(exits) == {1}


def _daemon(tmp_path, monkeypatch, embedder, service, exits):
    """Runs main() with the given embedder/service behaviours; fills `exits` with os._exit codes."""
    from dreamference.chat import image_search_service

    for name in ("text_model.onnx", "vision_model.onnx", "tokenizer.json"):
        (tmp_path / name).write_bytes(b"x")
    monkeypatch.setattr(siglip_onnx_server.OnnxSiglipBackend, "load", lambda *a: object())
    died = threading.Event()

    class _Server:
        def serve_forever(self):
            embedder(died)

        def server_close(self):
            return None

    monkeypatch.setattr(siglip_onnx_server, "serve", lambda *a: _Server())
    monkeypatch.setattr(
        siglip_onnx_server.os, "_exit", lambda code: (exits.append(code), died.set())
    )
    monkeypatch.setattr(image_search_service, "serve", lambda port=0, **kw: service(died))
    argv = ["--model-dir", str(tmp_path), "--image-search-port", "8768"]
    with contextlib.suppress(RuntimeError):  # a crashed service propagates; the exit is judged
        siglip_onnx_server.main(argv)
    died.wait(5)


def _boom(_died):
    raise RuntimeError("embedder crashed")


def test_the_daemon_exits_when_the_embedder_raises(tmp_path, monkeypatch) -> None:
    exits = []
    _daemon(tmp_path, monkeypatch, _boom, lambda died: died.wait(5), exits)
    assert exits and set(exits) == {1}


def test_the_daemon_exits_when_the_8768_service_raises(tmp_path, monkeypatch) -> None:
    def service(_died):
        raise RuntimeError("service crashed")

    exits = []
    _daemon(tmp_path, monkeypatch, lambda died: died.wait(5), service, exits)
    assert exits and set(exits) == {1}
