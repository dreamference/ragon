"""The node's text embedding service: `POST /v1/embeddings` in the shape of OpenAI's API.

Specified in specs/DREAMFERENCE_RAGON_CLAUDE_API.md §10.5 (CL-60). `ApiSidecars` mounts this folder
into the container `dreamference-embeddings`, whose image has ONNX Runtime and the tokenizer library
and nothing else of Ragon, so its files import only each other and the standard library. The model is
the document index's own (`snowflake-arctic-embed-m-v2.0`, int8) and runs on the CPU, one text at a
time and at most `MAX_TOKENS` tokens long: the memory of a text grows with the square of its length,
and the container's cap is set for that length. A longer text is refused, never cut.
"""

from .embedding_service import EmbeddingService
from .limits import MODEL_ID, THREADS

__all__ = ["MODEL_ID", "THREADS", "EmbeddingService"]
