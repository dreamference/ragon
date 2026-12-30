"""How a benchmark's container reaches a model server, and by what it knows that server (#5935).

The container has the address of its network's gateway and an empty home. The address is only the
route: with accounts on, the client in there sends its key over TLS alone, to a node that proves the
authority it was told to expect. Nobody is there to confirm one, so this machine names it, from its
own files and never from what a server says of itself.
"""

import json
from pathlib import Path
from typing import Final, NamedTuple, Self
from urllib.parse import urlsplit

from dreamference.config.ports import DEFAULT_MODEL_PORT, DOOR_PORT

HOST_VARIABLE: Final[str] = "DREAMFERENCE_VLLM_HOST"
FINGERPRINT_VARIABLE: Final[str] = "RAGON_CLUSTER_FINGERPRINT"
HTTPS: Final[str] = "https"
# An IPv6 address is the only address that contains it.
IPV6_SEPARATOR: Final[str] = ":"


class SweBenchNodeRoute(NamedTuple):
    """The address of a model server for a container, and the authority the server has to prove."""

    url: str
    fingerprint: str | None = None

    @classmethod
    def local(cls, gateway: str, port: int) -> Self:
        """The route to this machine's own model server.

        The fingerprint is that of the authority of the machine itself, also on a node with a
        cluster's door: that authority signs what the model port shows, and the client takes the
        cluster's only when this one vouches for it.

        Args:
            gateway: The container network's gateway address.
            port: The model server's port.

        Returns:
            Self: HTTPS and the fingerprint with accounts on, else plain HTTP and none.

        Raises:
            OSError: Accounts are on and the node's certificate authority cannot be read.
        """
        from dreamference.vllm_server.model_gate_tls import CA_CERT, ModelGateTls

        if not cls._accounts():
            return cls(cls._url("http", gateway, port))
        pem = (ModelGateTls.directory() / CA_CERT).read_bytes()
        fingerprint = ModelGateTls.fingerprint(pem).replace(":", "").lower()
        return cls(cls._url(HTTPS, gateway, port), fingerprint)

    @classmethod
    def relayed(cls, gateway: str, port: int, server: str) -> str:
        """The address of another machine's server behind a relay, which passes TLS through as it is.

        Args:
            gateway: The container network's gateway address.
            port: The relay's port.
            server: The other machine's base URL.

        Returns:
            str: The relay's address under the scheme of that URL.
        """
        return cls._url(HTTPS if urlsplit(server).scheme == HTTPS else "http", gateway, port)

    @staticmethod
    def port_of(server: str) -> int:
        """The port of a model server's base URL, or the one its scheme implies."""
        url = urlsplit(server)
        return url.port or (DOOR_PORT if url.scheme == HTTPS else DEFAULT_MODEL_PORT)

    def environment(self) -> dict[str, str]:
        """The variables that tell the client in a container this route."""
        known = {FINGERPRINT_VARIABLE: self.fingerprint} if self.fingerprint else {}
        return {HOST_VARIABLE: self.url, **known}

    @staticmethod
    def _url(scheme: str, address: str, port: int) -> str:
        host = f"[{address}]" if IPV6_SEPARATOR in address else address
        return f"{scheme}://{host}:{port}"

    @staticmethod
    def _accounts() -> bool:
        """Whether this machine's gate runs with accounts, by the record its server start wrote."""
        from dreamference.vllm_server.model_gate import GATE_DIR
        from dreamference.vllm_server.model_gate_service import NODE_FILE

        try:
            node = json.loads((Path(GATE_DIR) / NODE_FILE).read_text(encoding="utf-8"))
        except (OSError, ValueError):
            return False
        return isinstance(node, dict) and node.get("accounts") is True


__all__ = ["SweBenchNodeRoute"]
