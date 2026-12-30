"""Unit tests for dreamference.context_engine.embedding_calculator."""

from types import SimpleNamespace

import numpy as np
import pytest

from dreamference.context_engine import embedding_calculator as ec
from dreamference.context_engine.embedding_calculator import EmbeddingCalculator


class _FakeModel:
    def __init__(self, *args, **kwargs):
        self.init_args = args
        self.init_kwargs = kwargs
        self.max_seq_length = 0
        self.encode_calls: list[tuple[list[str], dict[str, object]]] = []

    def encode(self, texts: list[str], **kwargs) -> np.ndarray:
        self.encode_calls.append((texts, kwargs))
        if not texts:
            return np.empty((0, 3), dtype=np.float64)
        rows = [[float(idx + 1), float(len(text)), 0.5] for idx, text in enumerate(texts)]
        return np.array(rows, dtype=np.float64)


@pytest.fixture(autouse=True)
def _reset_calculator_state(monkeypatch: pytest.MonkeyPatch) -> None:
    monkeypatch.setattr(ec, "SentenceTransformer", ec._NOT_LOADED)
    monkeypatch.setattr(EmbeddingCalculator, "_model", None)
    monkeypatch.setattr(EmbeddingCalculator, "_unavailable", False)


def test_lazy_import_pins_revisions_cpu_and_caches_singleton(
    monkeypatch: pytest.MonkeyPatch,
) -> None:
    created: list[_FakeModel] = []
    imported: list[str] = []

    def factory(*args, **kwargs) -> _FakeModel:
        created.append(_FakeModel(*args, **kwargs))
        return created[-1]

    def fake_import(name: str) -> SimpleNamespace:
        imported.append(name)
        return SimpleNamespace(SentenceTransformer=factory)

    monkeypatch.setattr(ec.importlib, "import_module", fake_import)
    first = EmbeddingCalculator.embed_texts(["alpha"])
    second = EmbeddingCalculator.embed_texts(["beta"], prefix=ec.QUERY_PREFIX)

    assert imported == ["sentence_transformers"] and len(created) == 1
    model = created[0]
    assert model.init_args == (ec.EMBEDDING_MODEL,)
    assert model.init_kwargs == {
        "trust_remote_code": True,
        "revision": ec.EMBEDDING_REVISION,
        "config_kwargs": {"code_revision": ec.EMBEDDING_CODE_REVISION},
        "model_kwargs": {"code_revision": ec.EMBEDDING_CODE_REVISION},
        "device": ec.EMBEDDING_DEVICE,
    }
    assert model.max_seq_length == ec.MAX_SEQUENCE_TOKENS
    assert model.encode_calls[0] == (
        [f"{ec.DOCUMENT_PREFIX}alpha"],
        {
            "batch_size": ec.ENCODE_BATCH_SIZE,
            "normalize_embeddings": True,
            "convert_to_numpy": True,
        },
    )
    assert model.encode_calls[1][0] == [f"{ec.QUERY_PREFIX}beta"]
    assert first is not None and first.dtype == np.float32 and first.shape == (1, 3)
    assert second is not None and second.dtype == np.float32


def test_missing_sentence_transformers_returns_none_and_empty(
    monkeypatch: pytest.MonkeyPatch, capsys: pytest.CaptureFixture[str]
) -> None:
    def missing_import(name: str) -> None:
        raise ImportError(name)

    monkeypatch.setattr(ec.importlib, "import_module", missing_import)
    assert EmbeddingCalculator.embed_texts(["node-a"]) is None
    assert EmbeddingCalculator.compute_embeddings({"src/node_a.py": "x = 1"}) == {}
    assert ec.SentenceTransformer is None and capsys.readouterr().out == ""


@pytest.mark.xfail(strict=True, raises=AssertionError, reason="bug #6228: warning on stdout")
def test_load_failure_warns_once_and_does_not_retry(
    monkeypatch: pytest.MonkeyPatch, capsys: pytest.CaptureFixture[str]
) -> None:
    attempts = 0

    def failing_factory(*_args, **_kwargs) -> None:
        nonlocal attempts
        attempts += 1
        raise OSError("https://example.invalid unreachable")

    monkeypatch.setattr(ec, "SentenceTransformer", failing_factory)
    assert EmbeddingCalculator.embed_texts(["first"]) is None
    assert EmbeddingCalculator.embed_texts(["second"]) is None
    assert EmbeddingCalculator.compute_embeddings({"a.py": "pass"}) == {}
    assert attempts == 1
    captured = capsys.readouterr()
    assert captured.out == ""
    assert ec.EMBEDDING_MODEL in captured.err
    assert "OSError" in captured.err and "keyword only" in captured.err


def test_compute_embeddings_maps_paths_and_skips_model_when_empty(
    monkeypatch: pytest.MonkeyPatch,
) -> None:
    def fail_if_called(*_args, **_kwargs) -> None:
        raise AssertionError("model should not load for empty input")

    monkeypatch.setattr(ec, "SentenceTransformer", fail_if_called)
    assert EmbeddingCalculator.compute_embeddings({}) == {}
    monkeypatch.setattr(ec, "SentenceTransformer", _FakeModel)
    docs = {"pkg/node_a.py": "def run(): pass", "pkg/node_b.py": "VALUE = 2"}
    mapped = EmbeddingCalculator.compute_embeddings(docs)
    assert list(mapped.keys()) == ["pkg/node_a.py", "pkg/node_b.py"]
    assert all(vec.dtype == np.float32 and vec.shape == (3,) for vec in mapped.values())
    assert mapped["pkg/node_a.py"][0] == pytest.approx(1.0)
    assert mapped["pkg/node_b.py"][0] == pytest.approx(2.0)
    empty = EmbeddingCalculator.embed_texts([])
    assert empty is not None and empty.dtype == np.float32 and empty.shape == (0, 3)
