"""One node as `NodeStates` keeps it."""

import asyncio
from dataclasses import dataclass, field

from dreamference.node.group_endpoint.node_report import NodeReport
from dreamference.node.group_endpoint.node_state import NodeState


@dataclass
class WatchedNode:
    """A node of the cluster.

    Attributes:
        node_id: Its id.
        host: Its address.
        port: Its link port (`ModelGate.link_port` of its model port).
        state: Its state. Change it through `NodeStates` only.
        since: The clock's time of the last change of the state.
        report: Its last report, also when it is out now; None before the first.
        lost: Set once it is dead or removed, for `ForwardNode.lost`. A node that is back has a new
            one, so take it anew for each request.
        hung: Set while it answers its checks but its engine has not for 30 s, for `ForwardNode.hung`.
            It stays the same one.
        room: Its seats and longest request while it is in the pool, else None.
        passed: The version and the build it passed its self-test with, when they are known.
        changed: Its last report named others, so it is held out until it is tested again.
        wake: Set to check it now.
        task: What checks it.
        error: Why it last failed, and when, in seconds since 1970; None when it never did.
    """

    node_id: str
    host: str
    port: int
    state: NodeState
    since: float
    report: NodeReport | None = None
    lost: asyncio.Event = field(default_factory=asyncio.Event)
    hung: asyncio.Event = field(default_factory=asyncio.Event)
    room: tuple[int, int] | None = None
    passed: tuple[str, str] | None = None
    changed: bool = False
    wake: asyncio.Event = field(default_factory=asyncio.Event)
    task: asyncio.Task[None] | None = None
    error: tuple[str, float] | None = None
