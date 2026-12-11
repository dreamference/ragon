"""Turning a SigLIP request input into numbers: data URIs, image arrays, unit vectors (NODE_SIDECARS SC7)."""

import base64
import binascii
import io
import math
from typing import TYPE_CHECKING, Final

from dreamference.chat.siglip_embedder_error import EmbedderError

if TYPE_CHECKING:
    import numpy as np
    import numpy.typing as npt

MAX_IMAGE_PIXELS: Final[int] = 16 * 1024 * 1024
IMAGE_SIZE: Final[int] = 224
DATA_URI_PREFIX: Final[str] = "data:"
DATA_URI_SEPARATOR: Final[str] = ","
BASE64_MARKER: Final[str] = ";base64"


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
    if not uri.startswith(DATA_URI_PREFIX) or DATA_URI_SEPARATOR not in uri:
        raise EmbedderError("image inputs must be base64 data URIs")
    header, _, body = uri.partition(DATA_URI_SEPARATOR)
    if BASE64_MARKER not in header:
        raise EmbedderError("image inputs must be base64 data URIs")
    try:
        return base64.b64decode(body, validate=True)
    except (binascii.Error, ValueError) as error:
        raise EmbedderError("image input is not valid base64") from error


def preprocess_image(data: bytes) -> "npt.NDArray[np.float32]":
    """Decodes, resizes to 224 x 224 and scales to [-1, 1], channels first (SigLIP's recipe).

    Args:
        data (bytes): An encoded image.

    Returns:
        NDArray[float32]: A float32 array of shape (3, 224, 224).

    Raises:
        EmbedderError: When the bytes are not an image.
    """
    import numpy as np
    from PIL import Image

    try:
        with Image.open(io.BytesIO(data)) as source:
            if source.width * source.height > MAX_IMAGE_PIXELS:
                raise EmbedderError("image exceeds the decoded pixel budget")
            image = source.convert("RGB").resize((IMAGE_SIZE, IMAGE_SIZE), Image.Resampling.BICUBIC)
    except EmbedderError:
        raise
    except Exception as error:
        raise EmbedderError("input is not a decodable image") from error
    array = np.asarray(image, dtype=np.float32) / 255.0
    return ((array - 0.5) / 0.5).transpose(2, 0, 1)
