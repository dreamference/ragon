"""The two services of the node's API that `ApiSidecars` runs, and the memory each may take."""

from dataclasses import dataclass
from typing import Final

from dreamference.chat.embedding import MODEL_ID

EMBEDDINGS_CONTAINER: Final[str] = "dreamference-embeddings"
TTS_CONTAINER: Final[str] = "dreamference-tts"
# Measured on a DGX Spark: one text of 2,048 tokens peaks at 1,556 MiB, the model itself at 944 MiB.
EMBEDDINGS_CAP_MIB: Final[int] = 2048
# Measured on a DGX Spark: one text of 4,000 characters peaks at 1,269 MiB, two at once at 1,844.
TTS_CAP_MIB: Final[int] = 2048


@dataclass(frozen=True)
class ApiSidecar:
    """One service: its name in `node.json`, what it is, its container, model, port and cap."""

    name: str
    label: str
    container: str
    model: str
    port: int
    cap_mib: int


EMBEDDINGS: Final[ApiSidecar] = ApiSidecar(
    "embeddings",
    "embedding",
    EMBEDDINGS_CONTAINER,
    MODEL_ID,
    8201,
    EMBEDDINGS_CAP_MIB,
)
SPEECH: Final[ApiSidecar] = ApiSidecar(
    "speech",
    "text-to-speech",
    TTS_CONTAINER,
    "speaches-ai/Kokoro-82M-v1.0-ONNX",
    8202,
    TTS_CAP_MIB,
)
SIDECARS: Final[tuple[ApiSidecar, ...]] = (EMBEDDINGS, SPEECH)
