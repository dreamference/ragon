"""The node a request is forwarded to, as its caller knows it."""

import asyncio
import ipaddress
from dataclasses import dataclass, field


@dataclass(frozen=True)
class ForwardNode:
    """One node of the cluster, or the primary's own model.

    Attributes:
        node_id: The node's id. Its certificate must carry the name made from it.
        host: Its address on the network.
        port: Its port.
        marks_every_s: The longest its engine lets a streamed answer be silent, from the request to
            the end, before it sends a progress mark; None when it does not promise that, and then
            no stall limit applies. No engine promises it today: ragon-serve stops its marks at the
            first token, and is then silent while it writes a tool call, which it sends whole.
        lost: Set when the node is declared down or is removed: its requests then fail at once.
        hung: Set while the node's engine is believed to hang. A request there then fails once it has
            brought neither a token nor a mark for the stall time; one that moves goes on.
        local: The primary's own engine: plain HTTP, and only on a loopback address.
        engine_key: The own engine's API key, for a local node only.
    """

    node_id: str
    host: str
    port: int
    marks_every_s: float | None
    lost: asyncio.Event | None = None
    local: bool = False
    engine_key: str = field(default="", repr=False)
    hung: asyncio.Event | None = None

    def __post_init__(self) -> None:
        """Refuse a plain connection that leaves this machine, and a key sent to another one."""
        if self.local and not ipaddress.ip_address(self.host).is_loopback:
            raise ValueError("only a loopback address is reached without TLS")
        if self.engine_key and not self.local:
            raise ValueError("an engine key goes to the own engine only")
