"""One other node as provisioning is told of it (REMOTE_SESSIONS §7.2)."""

from dataclasses import dataclass
from typing import Final

DEFAULT_PORT: Final[int] = 8000


@dataclass
class NodeRecord:
    """One other node: where it is, the CA its certificate chains to, the pair key, its models."""

    node_id: str
    host: str
    ca_pem: bytes
    key: str
    port: int = DEFAULT_PORT
    models: list[str] | None = None
    server_name: str | None = None
