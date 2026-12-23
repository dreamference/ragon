"""Who may reach the Messages API: the plain-HTTP rule, `/airgapped on` and the API's key header.

Copied beside `model_gate_service.py` into the gate's container (standard library only) and loaded
only while `[features] claude_api` is on (RAGON_CLAUDE_API §8, CL-31 and CL-50).

At `/airgapped on` only this machine and its local network are served. The local network is what a
network card of this machine reaches without a router; an overlay's interface is a tunnel, not a
card, so its peers are never local, whatever their addresses look like.
"""

import ipaddress
import sys
from pathlib import Path
from typing import Any, Final

Network = ipaddress.IPv4Network | ipaddress.IPv6Network

KEY_HEADER: Final[bytes] = b"x-api-key"
AUTHORIZATION: Final[bytes] = b"authorization"
API_KEY: Final[bytes] = b"api-key"

# The accounts service's route for the level (`accounts_service.LEVEL_PATH`). It is the part of the
# node outside the container that the gate can ask, and the gate passes this path on for nobody.
LEVEL_PATH: Final[str] = "/internal/airgap-level"
HTTP_OK: Final[int] = 200
LEVEL: Final[str] = "level"
LEVEL_OFF: Final[str] = "off"
LEVEL_ON: Final[str] = "on"
AIRGAPPED: Final[str] = (
    "This node's air-gap level is on (`/airgapped on`): it answers this machine and its local "
    "network only, not a connection over remote access. Only the node's user can change that."
)
UNKNOWN: Final[str] = (
    "This node could not read its air-gap level, so it answers this machine and its local network "
    "only. Its user can start the model server again."
)
PLAIN: Final[str] = "Use https://"

ROUTES: Final[Path] = Path("/proc/net/route")
ROUTES_6: Final[Path] = Path("/proc/net/ipv6_route")
CARDS: Final[Path] = Path("/sys/class/net")
ETHERNET: Final[str] = (
    "1"  # `ARPHRD_ETHER`: a network card, Wi-Fi or a bridge; a tunnel has another
)
# The columns of the kernel's two tables that are read here.
NAME, DESTINATION, GATEWAY, MASK = 0, 1, 2, 7
DESTINATION_6, PREFIX_6, GATEWAY_6, NAME_6 = 0, 1, 4, 9


class ModelGateClaudeAccess:
    """The checks before the credential's, and the credential's own header."""

    # -- the local network ---------------------------------------------------------------------

    @classmethod
    def is_card(cls, name: str) -> bool:
        """Whether an interface is a network card, or a bridge, rather than a tunnel."""
        folder = CARDS / name
        try:
            kind = (folder / "type").read_text(encoding="ascii").strip()
        except (OSError, ValueError):
            return False
        return kind == ETHERNET and not (folder / "tun_flags").exists()

    @classmethod
    def rows(cls, table: Path) -> list[list[str]]:
        """The rows of one of the kernel's route tables; none when it cannot be read."""
        try:
            return [line.split() for line in table.read_text(encoding="ascii").splitlines()]
        except (OSError, ValueError):
            return []

    @classmethod
    def networks(cls) -> list[Network]:
        """The networks this machine's cards reach without a router."""
        found: list[tuple[str, Network]] = []
        for row in cls.rows(ROUTES)[1:]:
            if len(row) <= MASK or int(row[GATEWAY], 16) or not int(row[MASK], 16):
                continue
            address, mask = (
                ipaddress.IPv4Address(int(row[column], 16).to_bytes(4, sys.byteorder))
                for column in (DESTINATION, MASK)
            )
            found.append((row[NAME], ipaddress.IPv4Network(f"{address}/{mask}", strict=False)))
        for row in cls.rows(ROUTES_6):
            if len(row) <= NAME_6 or int(row[GATEWAY_6], 16) or not int(row[PREFIX_6], 16):
                continue
            start = ipaddress.IPv6Address(int(row[DESTINATION_6], 16))
            width = int(row[PREFIX_6], 16)
            found.append((row[NAME_6], ipaddress.IPv6Network((start, width), strict=False)))
        cards = {name: cls.is_card(name) for name in {name for name, _ in found}}
        return [network for name, network in found if cards[name]]

    @classmethod
    def is_local(cls, peer: str) -> bool:
        """Whether a peer is this machine or on its local network."""
        try:
            address = ipaddress.ip_address(peer.split("%", 1)[0])
        except ValueError:
            return False
        address = getattr(address, "ipv4_mapped", None) or address
        return address.is_loopback or any(address in network for network in cls.networks())

    @classmethod
    async def barred(cls, auth: Any, peer: str) -> str | None:  # noqa: ANN401 - the gate's `ModelGateAuth`
        """Why a peer is not served at the node's air-gap level; None when it is.

        The level is asked for only when it matters, and anew each time. A node that cannot tell
        its level counts as `on`, as everywhere (RAGON_AIRGAPPED §6.5).

        Args:
            auth: The gate's credential check, which reaches the accounts service.
            peer: The client's address.

        Returns:
            str | None: The sentence that refuses it.
        """
        if cls.is_local(peer):
            return None
        level = await cls.level(auth)
        if level == LEVEL_OFF:
            return None
        return AIRGAPPED if level == LEVEL_ON else UNKNOWN

    @classmethod
    async def level(cls, auth: Any) -> object:  # noqa: ANN401 - the gate's `ModelGateAuth`
        """The node's air-gap level as the accounts service tells it now; None when it cannot."""
        try:
            status, told = await auth.fetch(LEVEL_PATH)
        except OSError:
            return None
        return told.get(LEVEL) if status == HTTP_OK and isinstance(told, dict) else None

    # -- credentials ---------------------------------------------------------------------------

    @classmethod
    def carries_credential(cls, headers: list[tuple[bytes, bytes]]) -> bool:
        """Whether a request has a credential in a header."""
        return any(name in (KEY_HEADER, AUTHORIZATION, API_KEY) for name, _ in headers)

    @classmethod
    def for_check(cls, headers: list[tuple[bytes, bytes]]) -> list[tuple[bytes, bytes]]:
        """The headers as the gate's credential check reads them: `x-api-key` as its `api-key`.

        A bearer goes first, as it does there; an `x-api-key` goes before an `api-key`.
        """
        key = dict(headers).get(KEY_HEADER)
        if key is None:
            return headers
        return [pair for pair in headers if pair[0] != API_KEY] + [(API_KEY, key)]

    @classmethod
    def needs_https(cls, gate: Any, call: Any) -> bool:  # noqa: ANN401 - the gate and a ClaudeCall
        """Whether a request must come over HTTPS: a credential from another machine (AUTH §5).

        A gate that could not load its certificate listens on plain HTTP only. The rule holds there
        too: such a node serves these routes to itself alone. A request without a credential goes on
        (the model list is open), counted as the gate counts an older client's.
        """
        if call.writer.get_extra_info("ssl_object") is not None or gate.is_loopback(call.peer):
            return False
        if not cls.carries_credential(call.headers):
            if gate.tls_context is not None:
                gate.count_plain(call.peer)
            return False
        return True
