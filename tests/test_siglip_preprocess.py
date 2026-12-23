"""Unit tests for dreamference.chat.siglip_preprocess."""

import base64
import io
import math

import numpy as np
import pytest
from PIL import Image

from dreamference.chat import siglip_preprocess
from dreamference.chat.siglip_embedder_error import EmbedderError
from dreamference.chat.siglip_preprocess import (
    IMAGE_SIZE,
    decode_data_uri,
    normalize,
    preprocess_image,
)


def _encode_image(
    mode: str,
    size: tuple[int, int],
    color: int | tuple[int, ...],
    fmt: str = "PNG",
) -> bytes:
    """Encode a synthetic in-memory PIL image into raw image bytes."""
    buf = io.BytesIO()
    Image.new(mode, size, color).save(buf, format=fmt)
    return buf.getvalue()


def test_normalize_scales_to_unit_length_and_preserves_zero() -> None:
    unit = normalize([3.0, -4.0])
    assert pytest.approx(unit) == [0.6, -0.8]
    assert pytest.approx(math.hypot(*unit)) == 1.0
    assert normalize([0.0, 0.0, 0.0]) == [0.0, 0.0, 0.0]
    assert normalize([]) == []


def test_decode_data_uri_round_trips_valid_payload() -> None:
    payload = _encode_image("RGB", (8, 8), (10, 20, 30))
    encoded = base64.b64encode(payload).decode("ascii")
    assert decode_data_uri(f"data:image/png;base64,{encoded}") == payload


@pytest.mark.parametrize(
    ("uri", "match"),
    [
        ("https://example.invalid/image.png", "base64 data URIs"),
        ("data:image/png;base64", "base64 data URIs"),
        ("data:image/png,rawbytes", "base64 data URIs"),
        ("data:image/png;base64,not-valid-base64!!!", "not valid base64"),
    ],
)
def test_decode_data_uri_rejects_malformed_inputs(uri: str, match: str) -> None:
    with pytest.raises(EmbedderError, match=match):
        decode_data_uri(uri)


def test_preprocess_image_rgb_shape_dtype_and_range() -> None:
    raw = _encode_image("RGB", (48, 32), (255, 0, 128))
    tensor = preprocess_image(raw)

    assert tensor.shape == (3, IMAGE_SIZE, IMAGE_SIZE)
    assert tensor.dtype == np.float32
    assert float(tensor.min()) >= -1.0
    assert float(tensor.max()) <= 1.0
    assert np.allclose(tensor[0], 1.0)
    assert np.allclose(tensor[1], -1.0)
    expected_mid = (128.0 / 255.0 - 0.5) / 0.5
    assert np.allclose(tensor[2], expected_mid, atol=1e-6)


def test_preprocess_image_rgba_and_grayscale_modes() -> None:
    rgba_bytes = _encode_image("RGBA", (20, 30), (0, 255, 64, 128))
    rgba_tensor = preprocess_image(rgba_bytes)
    assert rgba_tensor.shape == (3, IMAGE_SIZE, IMAGE_SIZE)
    assert rgba_tensor.dtype == np.float32
    assert -1.0 <= float(rgba_tensor.min()) <= float(rgba_tensor.max()) <= 1.0
    assert np.allclose(rgba_tensor[0], -1.0)
    assert np.allclose(rgba_tensor[1], 1.0)

    gray_bytes = _encode_image("L", (25, 15), 200)
    gray_tensor = preprocess_image(gray_bytes)
    assert gray_tensor.shape == (3, IMAGE_SIZE, IMAGE_SIZE)
    assert gray_tensor.dtype == np.float32
    assert -1.0 <= float(gray_tensor.min()) <= float(gray_tensor.max()) <= 1.0
    assert np.array_equal(gray_tensor[0], gray_tensor[1])
    assert np.array_equal(gray_tensor[1], gray_tensor[2])


@pytest.mark.parametrize("bad_bytes", [b"", b"not an image", b"\x89PNG\r\n\x1a\ntruncated"])
def test_preprocess_image_rejects_invalid_bytes(bad_bytes: bytes) -> None:
    with pytest.raises(EmbedderError, match="not a decodable image"):
        preprocess_image(bad_bytes)


def test_preprocess_image_rejects_oversized_pixel_budget(monkeypatch: pytest.MonkeyPatch) -> None:
    monkeypatch.setattr(siglip_preprocess, "MAX_IMAGE_PIXELS", 100)
    oversized = _encode_image("RGB", (16, 16), (12, 34, 56))
    with pytest.raises(EmbedderError, match="exceeds the decoded pixel budget"):
        preprocess_image(oversized)
