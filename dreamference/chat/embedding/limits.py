"""What the embedding service serves, and how much of it at once."""

from typing import Final

PORT: Final[int] = 8000
MODEL_ID: Final[str] = "Snowflake/snowflake-arctic-embed-m-v2.0"
ROUTE: Final[str] = "/v1/embeddings"
HEALTH: Final[str] = "/health"
THREADS: Final[int] = 4
DIMENSIONS: Final[int] = 768
MAX_TOKENS: Final[int] = 2048
# Longer than MAX_TOKENS tokens of any real text; refused before it is tokenized.
MAX_CHARACTERS: Final[int] = MAX_TOKENS * 64
# The limits of the API itself for one request.
MAX_INPUTS: Final[int] = 2048
MAX_REQUEST_TOKENS: Final[int] = 300_000
MAX_BODY: Final[int] = 8 << 20
MAX_REQUESTS: Final[int] = 16
READ_SECONDS: Final[float] = 30.0
OK: Final[int] = 200
BAD_REQUEST: Final[int] = 400
NOT_FOUND: Final[int] = 404
TOO_LARGE: Final[int] = 413
BUSY: Final[int] = 429
FAILED: Final[int] = 500
FLOAT: Final[str] = "float"
FORMATS: Final[tuple[str, ...]] = (FLOAT, "base64")
