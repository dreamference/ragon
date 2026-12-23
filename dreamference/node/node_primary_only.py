"""A paired node's own ports accept only its primary (specs/DREAMFERENCE_FRONTDOOR.md R35, R36, R58).

A node is paired when it follows a primary and holds the cluster certificate that pairing gives it.
From then on the primary reaches its model over mutual TLS on the link port, and the public model
port and the search service serve this machine alone. A node that was paired before 0.9.12 has no
certificate and stays as it is until it gets one (R57). So do a single box and a primary.

The gate reads the same two facts at every request (`ModelGateService.primary_only`), so its port
closes without a restart. The search service has no such check: it moves to loopback.
"""

import sys
from typing import Final

from dreamference.node.cluster_tls import NODE_FILE, TRUST_FILE, ClusterTls

NOTICE: Final[str] = (
    "🔒 This machine is a node of the cluster of {primary} now. Its model port and its web search "
    "(port {search}) serve only this machine and the primary; other machines use {primary}.\n"
)
SEARCH_LEFT_OPEN: Final[str] = (
    "⚠️  The web search of this node may still be open to the network: {error}. "
    "Run `ragon-admin searxng start` here.\n"
)


class NodePrimaryOnly:
    """Tells whether this machine is a paired node, and closes its ports when it becomes one."""

    @classmethod
    def on(cls) -> bool:
        """Whether this machine follows a primary and holds the certificate of its cluster."""
        from dreamference.node.node_settings import NodeSettings

        folder = ClusterTls.directory()
        return NodeSettings.pinned_primary() is not None and all(
            (folder / name).is_file() for name in (NODE_FILE, TRUST_FILE)
        )

    @classmethod
    def apply(cls) -> None:
        """Closes the ports of a paired node and says so; nothing on any other machine.

        Safe to repeat: a renewed certificate changes nothing. A fault is said and never raised,
        because the pairing stands without this step.
        """
        if not cls.on():
            return
        from dreamference.vllm_server.model_gate import GATE_DIR, ModelGate

        try:
            if GATE_DIR.is_dir():
                ModelGate.write_node_info()
            changed = cls._close_search()
        except Exception as error:  # noqa: BLE001 - see above
            sys.stderr.write(SEARCH_LEFT_OPEN.format(error=error))
            return
        if changed:
            from dreamference.chat.searxng_sidecar import SEARXNG_HOST_PORT
            from dreamference.node.node_settings import NodeSettings

            primary = NodeSettings.primary_name()
            sys.stderr.write(NOTICE.format(primary=primary, search=SEARXNG_HOST_PORT))

    @staticmethod
    def _close_search() -> bool:
        """Moves a search service that the network can reach to loopback; whether it did."""
        from dreamference.chat.searxng_sidecar import SearxngSidecar
        from dreamference.node.node_advertiser import NodeAdvertiser
        from dreamference.node.node_settings import NodeSettings

        if SearxngSidecar.published_address() in ("", NodeSettings.search_bind_address()):
            return False
        if not SearxngSidecar.start():
            raise OSError("SearXNG did not start again")
        NodeAdvertiser.on_searxng_started()
        return True
