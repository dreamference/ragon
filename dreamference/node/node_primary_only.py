"""A paired node's own ports accept only its primary (specs/DREAMFERENCE_FRONTDOOR.md R35, R36, R58).

A node is paired when it holds its primary's key and the cluster certificate that pairing gives it.
From then on the primary reaches its model over mutual TLS on the link port, and the public model
port and the search service serve this machine alone. A node that was paired before 0.9.12 has no
certificate and stays as it is until it gets one (R57). So do a single box and a primary.

`ragon-admin node add` gives a machine that did not wait for a primary the key and the certificate
and no role: the settings name no primary, so its person keeps the web page, the model and `ragon`
there. It accepts only its primary all the same (tracker #3746), as a Mac or Windows node does, whose
rule is this one (`primary` in ragon-rs/remote-node/src/primary_only.rs).

The gate reads the same at every request (`ModelGateService.primary_only`), so its port closes
without a restart. The search service has no such check: it moves to loopback. So does a forge
that is a read-only mirror (`ForgeBind.advertised_addresses`).
"""

import contextlib
import sys
from typing import Final

from dreamference.node.cluster_tls import NODE_FILE, TRUST_FILE, ClusterTls

# In the node's settings from the moment its ports closed until they opened again.
CLOSED: Final[str] = "ports_closed"
MODEL_PORT: Final[str] = "model port"
WITH_SEARCH: Final[str] = "model port and its web search (port {search})"
NOTICE: Final[str] = (
    "🔒 This machine is a node of the cluster of {primary} now. Its {ports} accept only this "
    "machine and the primary; other machines use {primary}.\n"
)
OPEN_AGAIN: Final[str] = (
    "🔓 This machine is not a node of a cluster any more. Its {ports} accept other machines again, "
    "as this machine's own settings say.\n"
)
SEARCH_LEFT_OPEN: Final[str] = (
    "⚠️  The web search of this node may still be open to the network: {error}. "
    "Run `ragon-admin searxng start` here.\n"
)
SEARCH_LEFT_CLOSED: Final[str] = (
    "⚠️  The web search of this machine may still accept only this machine: {error}. "
    "Run `ragon-admin searxng start` here.\n"
)
FORGE_LEFT: Final[str] = (
    "⚠️  The forge of this machine may still listen where it did: {error}. "
    "Run `ragon-admin forge on` here.\n"
)


class NodePrimaryOnly:
    """Tells whether this machine is a paired node, and closes and opens its ports."""

    @classmethod
    def on(cls) -> bool:
        """Whether this machine accepts only its primary."""
        return cls.primary() is not None

    @classmethod
    def primary(cls) -> str | None:
        """The id of the one primary this machine accepts; None when it accepts everybody.

        It is empty when the key of that primary names nobody or is damaged: only a key that is
        missing means that there is no primary.
        """
        from dreamference.node.node_admin_hop import NodeAdminHop
        from dreamference.node.node_admin_runtime import NodeAdminRuntime
        from dreamference.node.node_settings import NodeSettings

        folder = ClusterTls.directory()
        if not all((folder / name).is_file() for name in (NODE_FILE, TRUST_FILE)):
            return None
        if pinned := NodeSettings.pinned_primary():
            return pinned
        if NodeSettings.auth_primary():
            return None
        try:
            return NodeAdminRuntime.read_pin(NodeAdminHop.primary_key_path())[0]
        except FileNotFoundError:
            return None
        except (OSError, ValueError):
            return ""

    @classmethod
    def apply(cls) -> None:
        """Closes the ports of a machine that became a paired node, opens those of one that was.

        It says once what changed, and does nothing on any other machine. Safe to repeat: a
        renewed certificate changes nothing. A fault is said and never raised, because the pairing
        or its end stands without this step; the next call tries again.
        """
        from dreamference.node.node_settings import NodeSettings

        on, closed = cls.on(), NodeSettings.read_value(CLOSED) is True
        if not on and not closed:
            return
        from dreamference.vllm_server.model_gate import GATE_DIR, ModelGate

        search, moved, fault = False, False, None
        try:
            if GATE_DIR.is_dir():
                ModelGate.write_node_info()
            if on != closed:
                NodeSettings.advertise()  # as a node of that primary, or as a machine of its own
            search, moved = cls._move_search()
        except Exception as error:  # noqa: BLE001 - see above
            fault = error
        if moved or on != closed:
            cls._tell(on=on, search=search)
        if fault is not None:
            left = SEARCH_LEFT_OPEN if on else SEARCH_LEFT_CLOSED
            sys.stderr.write(left.format(error=fault))
        cls._move_forge()
        if on != closed and (on or fault is None):
            NodeSettings.write_value(CLOSED, True if on else None)

    @staticmethod
    def _move_forge() -> None:
        """Starts a running forge again where it may listen now, instead of at its next tick."""
        from dreamference.forge.forge_service import ForgeService

        try:
            # What this step prints is no part of the answer the primary reads on stdout.
            with contextlib.redirect_stdout(sys.stderr):
                ForgeService.rebind()
        except Exception as error:  # noqa: BLE001 - as in `apply`
            sys.stderr.write(FORGE_LEFT.format(error=error))

    @staticmethod
    def _tell(*, on: bool, search: bool) -> None:
        from dreamference.chat.searxng_sidecar import SEARXNG_HOST_PORT
        from dreamference.node.node_settings import LOOPBACK, NodeSettings

        # A search that its own settings keep on this machine did not open.
        search = search and (on or NodeSettings.search_bind_address() != LOOPBACK)
        ports = WITH_SEARCH.format(search=SEARXNG_HOST_PORT) if search else MODEL_PORT
        text = OPEN_AGAIN.format(ports=ports)
        if on:
            text = NOTICE.format(primary=NodeSettings.primary_name(), ports=ports)
        sys.stderr.write(text if search else text.replace(" accept ", " accepts ", 1))

    @staticmethod
    def _move_search() -> tuple[bool, bool]:
        """Publishes the search service where the settings now say.

        Returns:
            tuple[bool, bool]: Whether this machine has one, and whether it moved.
        """
        from dreamference.advisor.serve_only import AdvisorServeOnly
        from dreamference.chat.searxng_sidecar import SearxngSidecar
        from dreamference.node.node_advertiser import NodeAdvertiser
        from dreamference.node.node_settings import NodeSettings

        if AdvisorServeOnly.on():
            return False, False  # it is off, and moves when it starts again
        published = SearxngSidecar.published_address()
        if published in ("", NodeSettings.search_bind_address()):
            return bool(published), False
        if not SearxngSidecar.start():
            raise OSError("SearXNG did not start again")
        NodeAdvertiser.on_searxng_started()
        return True, True
