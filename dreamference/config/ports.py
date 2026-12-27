"""Ports and default endpoints shared across Dreamference.

One home for the numbers the CLI, the model server's manager, the model gate, the node and the
forge all spell: the model server's public port, the loopback port the engine sits on behind the
model gate, the port `ragon web` is served on and SearXNG's port. This module imports nothing, so
any module may import it.
"""

from typing import Final

DEFAULT_MODEL_PORT: Final[int] = 8000
# The engine's port is the public one plus this, on loopback only (8000 -> 18000).
ENGINE_PORT_OFFSET: Final[int] = 10000
ENGINE_PORT: Final[int] = DEFAULT_MODEL_PORT + ENGINE_PORT_OFFSET
# A paired node's port for its primary, mutual TLS only, is the public one plus this (8000 -> 18200).
NODE_LINK_PORT_OFFSET: Final[int] = 10200
# A primary's door, the one address of its cluster (specs/DREAMFERENCE_FRONTDOOR.md R9).
DOOR_PORT: Final[int] = 443
WEB_PORT: Final[int] = 3100
SEARXNG_PORT: Final[int] = 8888
# The accounts service, on loopback only: the gate forwards the authentication routes to it
# (specs/DREAMFERENCE_AUTH.md §9).
ACCOUNTS_PORT: Final[int] = 18100
# The primary watchdog's read-only status page, on loopback only (PORT in
# ragon-rs/watchdog/src/status.rs, specs/DREAMFERENCE_PRIMARY_WATCHDOG.md W7).
WATCHDOG_STATUS_PORT: Final[int] = 3197
DEFAULT_VLLM_HOST: Final[str] = f"http://localhost:{DEFAULT_MODEL_PORT}"
