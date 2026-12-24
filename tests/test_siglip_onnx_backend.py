"""Unit tests for dreamference.chat.siglip_onnx_backend."""

import sys
import types

import numpy as np
import pytest

from dreamference.chat import siglip_onnx_backend
from dreamference.chat.siglip_embedder_error import EmbedderError
from dreamference.chat.siglip_onnx_backend import CPU_PROVIDER, TEXT_LENGTH, OnnxSiglipBackend
from dreamference.chat.siglip_tokenizer_adapter import TokenizerAdapter


class _FakeSession:
    def __init__(self, input_name: str, rows: list[list[float]]) -> None:
        self.input_name = input_name
        self.rows = rows
        self.calls: list[tuple[object, dict[str, np.ndarray]]] = []

    def get_inputs(self) -> list[types.SimpleNamespace]:
        return [types.SimpleNamespace(name=self.input_name)]

    def run(self, output_names: None, input_feed: dict[str, np.ndarray]) -> list[np.ndarray]:
        self.calls.append((output_names, input_feed))
        return [np.asarray(self.rows, dtype=np.float32)]


class _FakeTokenizer:
    def __init__(self) -> None:
        self.seen: list[str] = []

    def encode(self, text: str) -> list[int]:
        self.seen.append(text)
        return [idx + 2 for idx, _ in enumerate(text)]


def test_constants_and_init_store_attributes() -> None:
    assert (TEXT_LENGTH, CPU_PROVIDER) == (64, "CPUExecutionProvider")
    text_sess = _FakeSession("input_ids", [[1.0, 0.0]])
    vision_sess = _FakeSession("pixel_values", [[0.0, 1.0]])
    tok = _FakeTokenizer()
    backend = OnnxSiglipBackend(text_sess, vision_sess, tok, "siglip-node-a")
    assert (backend.text_session, backend.vision_session) == (text_sess, vision_sess)
    assert (backend.tokenizer, backend.model_id) == (tok, "siglip-node-a")


def test_load_pins_cpu_provider_and_wraps_tokenizer(monkeypatch: pytest.MonkeyPatch) -> None:
    ort_calls: list[tuple[str, list[str]]] = []
    tok_files: list[str] = []
    sessions = [_FakeSession("ids", [[3.0, 4.0]]), _FakeSession("pixels", [[1.0, 0.0]])]
    fake_ort = types.ModuleType("onnxruntime")
    fake_ort.InferenceSession = lambda path, providers: (
        ort_calls.append((path, list(providers))) or sessions[len(ort_calls) - 1]
    )

    class _RawTokenizer:
        @staticmethod
        def from_file(path: str) -> "_RawTokenizer":
            tok_files.append(path)
            return _RawTokenizer()

        def encode(self, _text: str) -> types.SimpleNamespace:
            return types.SimpleNamespace(ids=[7, 8, 9])

    fake_tok = types.ModuleType("tokenizers")
    fake_tok.Tokenizer = _RawTokenizer
    monkeypatch.setitem(sys.modules, "onnxruntime", fake_ort)
    monkeypatch.setitem(sys.modules, "tokenizers", fake_tok)

    backend = OnnxSiglipBackend.load(
        "node-a/text.onnx", "node-a/vision.onnx", "node-a/tok.json", "model.example.invalid"
    )
    assert tok_files == ["node-a/tok.json"]
    assert ort_calls == [
        ("node-a/text.onnx", [CPU_PROVIDER]),
        ("node-a/vision.onnx", [CPU_PROVIDER]),
    ]
    assert isinstance(backend.tokenizer, TokenizerAdapter)
    assert backend.model_id == "model.example.invalid"
    assert backend.embed_texts(["Hi"]) == [[pytest.approx(0.6), pytest.approx(0.8)]]


def test_ids_lowercases_pads_exact_and_truncates() -> None:
    tok = _FakeTokenizer()
    backend = OnnxSiglipBackend(_FakeSession("t", []), _FakeSession("v", []), tok, "node-a")
    assert backend._ids("") == [1] * 64
    assert backend._ids("AbC") == [2, 3, 4] + [1] * 61
    assert tok.seen[-1] == "abc"
    assert backend._ids("x" * 64) == list(range(2, 66))
    assert backend._ids("y" * 90) == list(range(2, 66))


def test_embed_texts_batches_int64_and_normalizes_including_zero_row() -> None:
    text_sess = _FakeSession("input_ids", [[3.0, 4.0], [0.0, 0.0]])
    backend = OnnxSiglipBackend(text_sess, _FakeSession("v", []), _FakeTokenizer(), "node-a")
    vectors = backend.embed_texts(["AB", ""])
    out_names, feed = text_sess.calls[0]
    assert out_names is None and feed["input_ids"].dtype == np.int64
    assert feed["input_ids"].shape == (2, 64)
    assert vectors == [[pytest.approx(0.6), pytest.approx(0.8)], [0.0, 0.0]]
    assert all(isinstance(val, float) for row in vectors for val in row)
    empty = OnnxSiglipBackend(_FakeSession("t", []), _FakeSession("v", []), _FakeTokenizer(), "m")
    assert empty.embed_texts([]) == []


def test_embed_images_batches_float32_and_rejects_invalid(monkeypatch: pytest.MonkeyPatch) -> None:
    vision_sess = _FakeSession("pixel_values", [[0.0, 5.0], [0.0, 0.0]])
    backend = OnnxSiglipBackend(_FakeSession("t", []), vision_sess, _FakeTokenizer(), "node-a")
    with pytest.raises(ValueError):
        backend.embed_images([])
    with pytest.raises(EmbedderError):
        backend.embed_images([b"not-an-image"])
    assert vision_sess.calls == []
    monkeypatch.setattr(
        siglip_onnx_backend,
        "preprocess_image",
        lambda raw: np.full((3, 224, 224), float(raw[0]), dtype=np.float64),
    )
    vectors = backend.embed_images([b"\x01", b"\x02"])
    out_names, feed = vision_sess.calls[0]
    assert out_names is None and feed["pixel_values"].dtype == np.float32
    assert feed["pixel_values"].shape == (2, 3, 224, 224)
    assert vectors == [[0.0, pytest.approx(1.0)], [0.0, 0.0]]


class _TwoOutputSession(_FakeSession):
    """An export that lists last_hidden_state (3D) before pooler_output (2D), as SigLIP ONNX does."""

    def get_outputs(self) -> list[types.SimpleNamespace]:
        return [
            types.SimpleNamespace(name="last_hidden_state"),
            types.SimpleNamespace(name="pooler_output"),
        ]

    def run(self, output_names: None, input_feed: dict[str, np.ndarray]) -> list[np.ndarray]:
        hidden = np.ones((len(self.rows), 3, 4), dtype=np.float32)
        return [hidden, np.asarray(self.rows, dtype=np.float32)]


def test_the_pooled_output_is_read_by_name_not_position() -> None:
    backend = OnnxSiglipBackend(
        _TwoOutputSession("input_ids", [[3.0, 4.0]]),
        _TwoOutputSession("pixel_values", [[0.0, 2.0]]),
        _FakeTokenizer(),
        "m",
    )
    assert backend.embed_texts(["a"]) == [[0.6, 0.8]]


class _HiddenStateOnlySession:
    """A SigLIP tower exported with only `last_hidden_state`: (batch, seq, 768), no pooler output."""

    def __init__(self, input_name: str) -> None:
        self.input_name = input_name

    def get_inputs(self) -> list[types.SimpleNamespace]:
        return [types.SimpleNamespace(name=self.input_name)]

    def run(self, output_names: None, input_feed: dict[str, np.ndarray]) -> list[np.ndarray]:
        batch = next(iter(input_feed.values())).shape[0]
        hidden = np.zeros((batch, 3, 768), dtype=np.float32)
        # Each input its own direction, spread over the sequence.
        for row in range(batch):
            hidden[row, :, row] = [3.0, 0.0, 3.0]
        return [hidden]


def test_text_embeddings_from_a_last_hidden_state_tower_are_one_768_vector_per_text() -> None:
    backend = OnnxSiglipBackend(
        _HiddenStateOnlySession("input_ids"),
        _HiddenStateOnlySession("pixel_values"),
        _FakeTokenizer(),
        "m",
    )
    vectors = backend.embed_texts(["a cat", "a dog"])
    assert len(vectors) == 2
    for row, vector in enumerate(vectors):
        assert len(vector) == 768
        assert vector == [float(place == row) for place in range(768)]


def test_image_embeddings_from_a_last_hidden_state_tower_are_one_768_vector_per_image(
    monkeypatch: pytest.MonkeyPatch,
) -> None:
    monkeypatch.setattr(
        siglip_onnx_backend, "preprocess_image", lambda _raw: np.zeros((3, 224, 224))
    )
    backend = OnnxSiglipBackend(
        _HiddenStateOnlySession("input_ids"),
        _HiddenStateOnlySession("pixel_values"),
        _FakeTokenizer(),
        "m",
    )
    vectors = backend.embed_images([b"a", b"b", b"c"])
    assert vectors == [[float(place == row) for place in range(768)] for row in range(3)]
