"""Where a request to the accounts service really came from (enterprise auth spec §6.1).

The service listens on loopback, so the address arrives in headers. The node's gate drops a
client's own copies and sets `X-Ragon-Local` for a caller on the node or `X-Ragon-Source` for
any other. `ragon web` names its browser in `X-Ragon-Peer`. A secondary adds the address it
saw and its node key, which count only for a member the primary knows.
"""

import ipaddress
from collections.abc import Callable
from typing import Final

from dreamference.node.node_pairing import MONITOR_LAN_PREFIXES, MONITOR_ULA
from dreamference.remote.remote_enrolment import OVERLAY_RANGE

LOCAL_SOURCE: Final[str] = "local"
UNKNOWN_SOURCE: Final[str] = "unknown"
LOCAL_HEADER: Final[str] = "x-ragon-local"
LOCAL_MARK: Final[str] = "1"
SOURCE_HEADER: Final[str] = "x-ragon-source"
RELAY_HEADER: Final[str] = "x-ragon-peer"
CLIENT_ADDRESS_HEADER: Final[str] = "x-ragon-client-address"
NODE_KEY_HEADER: Final[str] = "x-ragon-node-key"


class AccountsSource:
    """Reads a request's source from its headers."""

    @classmethod
    def address(cls, text: str) -> str:
        """An IP address in one spelling (no zone, IPv4-mapped as IPv4), or `unknown`."""
        try:
            found = ipaddress.ip_address(text.strip().split("%", 1)[0])
        except ValueError:
            return UNKNOWN_SOURCE
        mapped = getattr(found, "ipv4_mapped", None)
        return str(mapped or found)

    @classmethod
    def is_loopback(cls, address: str) -> bool:
        """Whether `address` (as `address()` spells it) is a loopback one."""
        return address != UNKNOWN_SOURCE and ipaddress.ip_address(address).is_loopback

    @classmethod
    def password_network(cls, source: str) -> bool:
        """Whether the trusted ingress identified the console, LAN or overlay."""
        if source == LOCAL_SOURCE:
            return True
        # A pinned secondary prefixes its own console address with the member source.
        member, separator, client = source.partition("/")
        if separator:
            return cls.is_loopback(cls.address(client)) and cls.password_network(member)
        try:
            ip = ipaddress.ip_address(source)
        except ValueError:
            return False
        if isinstance(ip, ipaddress.IPv4Address):
            return (
                ip.is_loopback or ip in OVERLAY_RANGE or ip.packed.startswith(MONITOR_LAN_PREFIXES)
            )
        return ip.is_loopback or ip.is_link_local or ip in MONITOR_ULA

    @classmethod
    def of(cls, headers: dict[str, str], member: Callable[[str], bool] | None = None) -> str:
        """The source to count a request against.

        Args:
            headers: The request headers, names lower-case.
            member: Whether a node key belongs to a pinned member; None trusts no forwarding.

        Returns:
            str: `local` for the node's own loopback or console, else an address or `unknown`.
        """
        if headers.get(LOCAL_HEADER, "").strip() == LOCAL_MARK:
            return LOCAL_SOURCE
        named = headers.get(SOURCE_HEADER) or headers.get(RELAY_HEADER)
        source = LOCAL_SOURCE
        if named is not None:
            source = cls.address(named)
            if cls.is_loopback(source):
                source = LOCAL_SOURCE
        client = headers.get(CLIENT_ADDRESS_HEADER)
        key = headers.get(NODE_KEY_HEADER, "")
        if client is None or member is None or not key or not member(key):
            return source
        seen = cls.address(client)
        if seen == UNKNOWN_SOURCE:
            return source
        # The member's own console is not the primary's: it never earns the local exemption.
        return f"{source}/{seen}" if cls.is_loopback(seen) else seen
