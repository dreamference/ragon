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
# The API's own limit of texts.
MAX_INPUTS: Final[int] = 2048
# Lower than the API's 300,000: this many take up to 90 s at the longest texts, and the gate waits
# 300 s for an answer.
MAX_REQUEST_TOKENS: Final[int] = 100_000
MAX_BODY: Final[int] = 8 << 20
# Requests worked on at once. The model takes one text at a time anyway, and the vectors of a full
# request take about 80 MB while its answer is written; more would not fit under the container's cap.
MAX_REQUESTS: Final[int] = 3
# Connections the kernel holds until the server accepts them. With the standard library's 5, macOS
# resets the ones over it when the accept thread is late, before a request is ever refused by name.
BACKLOG: Final[int] = 128
# How long another request waits for a place, unread, before it is told to try again.
WAIT_SECONDS: Final[float] = 30.0
READ_SECONDS: Final[float] = 30.0
OK: Final[int] = 200
BAD_REQUEST: Final[int] = 400
NOT_FOUND: Final[int] = 404
TOO_LARGE: Final[int] = 413
BUSY: Final[int] = 429
FAILED: Final[int] = 500
FLOAT: Final[str] = "float"
FORMATS: Final[tuple[str, ...]] = (FLOAT, "base64")
