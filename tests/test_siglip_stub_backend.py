"""Unit tests for dreamference.chat.siglip_stub_backend."""

import hashlib
import math

from dreamference.chat.siglip_preprocess import normalize
from dreamference.chat.siglip_stub_backend import StubSiglipBackend


def _l2_norm(vector: list[float]) -> float:
    """Return the Euclidean norm of a vector."""
    return math.sqrt(sum(value * value for value in vector))


def test_metadata_attributes() -> None:
    """StubSiglipBackend exposes expected model_id and embedding dimension."""
    backend = StubSiglipBackend()
    assert StubSiglipBackend.model_id == "stub-siglip"
    assert backend.model_id == "stub-siglip"
    assert StubSiglipBackend.DIM == 8
    assert backend.DIM == 8


def test_empty_inputs_return_empty_lists() -> None:
    """Empty text and image batches produce empty embedding lists."""
    backend = StubSiglipBackend()
    assert backend.embed_texts([]) == []
    assert backend.embed_images([]) == []


def test_embed_texts_dimensions_and_unit_normalization() -> None:
    """Text embeddings have length DIM, finite floats, and unit L2 norm."""
    backend = StubSiglipBackend()
    texts = ["", "diagram of architecture", "unicode text: café αβγ"]
    vectors = backend.embed_texts(texts)

    assert len(vectors) == len(texts)
    for vector in vectors:
        assert len(vector) == StubSiglipBackend.DIM
        assert all(isinstance(x, float) and math.isfinite(x) for x in vector)
        assert math.isclose(_l2_norm(vector), 1.0, rel_tol=1e-9, abs_tol=1e-9)


def test_embed_images_dimensions_and_unit_normalization() -> None:
    """Image embeddings have length DIM, finite floats, and unit L2 norm."""
    backend = StubSiglipBackend()
    images = [b"", b"\x89PNG\r\n\x1a\n", bytes(range(64))]
    vectors = backend.embed_images(images)

    assert len(vectors) == len(images)
    for vector in vectors:
        assert len(vector) == StubSiglipBackend.DIM
        assert all(isinstance(x, float) and math.isfinite(x) for x in vector)
        assert math.isclose(_l2_norm(vector), 1.0, rel_tol=1e-9, abs_tol=1e-9)


def test_deterministic_across_calls_instances_and_batch_order() -> None:
    """Embeddings are deterministic across calls, instances, and batch ordering."""
    first = StubSiglipBackend()
    second = StubSiglipBackend()

    texts = ["alpha", "beta", "alpha"]
    text_vecs = first.embed_texts(texts)
    assert text_vecs == second.embed_texts(texts)
    assert text_vecs[0] == text_vecs[2]
    assert text_vecs[0] != text_vecs[1]
    assert list(reversed(text_vecs[:2])) == first.embed_texts(["beta", "alpha"])

    images = [b"frame-a", b"frame-b", b"frame-a"]
    image_vecs = first.embed_images(images)
    assert image_vecs == second.embed_images(images)
    assert image_vecs[0] == image_vecs[2]
    assert image_vecs[0] != image_vecs[1]
    assert list(reversed(image_vecs[:2])) == first.embed_images([b"frame-b", b"frame-a"])


def test_vector_derivation_and_utf8_parity() -> None:
    """_vector derives normalized SHA-256 vectors and matches UTF-8 text encoding."""
    backend = StubSiglipBackend()
    sample = "chart-caption-42"
    seed = sample.encode("utf-8")

    digest = hashlib.sha256(seed).digest()
    expected = normalize([digest[i] - 127.5 for i in range(StubSiglipBackend.DIM)])

    assert backend._vector(seed) == expected
    assert backend.embed_texts([sample]) == [expected]
    assert backend.embed_images([seed]) == [expected]
