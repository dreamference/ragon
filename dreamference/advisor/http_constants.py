"""The advisor HTTP front's constants."""

from typing import Final

MODEL_ID: Final[str] = "glm-5.3-advisor"
HOST: Final[str] = "127.0.0.1"
DEFAULT_PORT: Final[int] = 8730
MAX_BODY: Final[int] = 4 * 1024 * 1024
DEFAULT_MAX_NEW: Final[int] = 1024
MODELS_PATH: Final[str] = "/v1/models"
CHAT_PATH: Final[str] = "/v1/chat/completions"
PEER_FLAG: Final[str] = "--peer"
KEY_FLAG: Final[str] = "--link-key"
PEERS_FLAG: Final[str] = "--link-peers"
PEER_PROBE_S: Final[float] = 2.0
RUN_TIMEOUT_S: Final[float] = 3600.0
