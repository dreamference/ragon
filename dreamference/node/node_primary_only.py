"""A paired node's own ports accept only its primary (specs/DREAMFERENCE_FRONTDOOR.md R35, R36, R58).

A node is paired when it holds its primary's key and the cluster certificate that pairing gives it.
From then on the primary reaches its model over mutual TLS on the link port, and the public model
port and the search service serve this machine alone. A node that was paired before 0.9.12 has no
certificate and stays as it is until it gets one (R57). So do a single box and a primary.

`ragon-admin node add` gives a machine that did not wait for a primary the key and the certificate
and no role: the settings name no primary, so its person keeps the web page, the model and `ragon`
there. It accepts only its primary all the same (tracker #3746), as a Mac or Windows node does, whose
rule is this one (`primary` in ragon-rs/remote-node/src/primary_only.rs).

What closed stays closed: a certificate, a key or a record that is lost or damaged opens nothing.
Only leaving the cluster does, or becoming a primary (`PAIRED_FILE`).

The gate reads the same at every request (`ModelGateService.primary_only`), so its port closes
without a restart. The search service has no such check: it moves to loopback. So does a forge
that is a read-only mirror (`ForgeBind.advertised_addresses`).
"""

import contextlib
import sys
from collections.abc import Callable
from typing import Final

from dreamference.node.cluster_tls import NODE_FILE, PAIRED_FILE, TRUST_FILE, ClusterTls

# In the node's settings from the moment its ports closed until they opened again.
CLOSED: Final[str] = "ports_closed"
MODEL_PORT: Final[str] = "model port"
SEARCH_HERE: Final[str] = "its web search (port {search}) accepts only this machine"
WITH_SEARCH: Final[str] = "model port and its web search (port {search})"
NOTICE: Final[str] = (
    "🔒 This machine is a node of the cluster of {primary} now. Its model port accepts only "
    "this machine and the primary{also}; other machines use {primary}.\n"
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
PORT_LEFT: Final[str] = (
    "⚠️  The ports of this machine may still accept what they did: {error}. "
    "Run `ragon-admin node upgrade --notice` here.\n"
)
FORGE_LEFT: Final[str] = (
    "⚠️  The forge of this machine may still listen where it did: {error}. "
    "Run `ragon-admin forge off` on this secondary.\n"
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

        It is empty when the key of that primary names nobody, is damaged, or was lost after the
        pairing: only a machine that no pairing closed has no primary when its key is missing.
        """
        from dreamference.node.node_admin_hop import NodeAdminHop
        from dreamference.node.node_admin_runtime import NodeAdminRuntime
        from dreamference.node.node_settings import NodeSettings

        folder = ClusterTls.directory()
        kept = (folder / PAIRED_FILE).is_file()
        if not kept and not all((folder / name).is_file() for name in (NODE_FILE, TRUST_FILE)):
            return None
        if pinned := NodeSettings.pinned_primary():
            return pinned
        if NodeSettings.auth_primary():
            return None
        try:
            return NodeAdminRuntime.read_pin(NodeAdminHop.primary_key_path())[0]
        except FileNotFoundError:
            return "" if kept else None
        except (OSError, ValueError):
            return ""

    @classmethod
    def apply(cls, *, reconcile: bool = False) -> str | None:
        """Closes the ports of a machine that became a paired node, opens those of one that was.

        It says once what changed, and does nothing on any other machine. Safe to repeat: a
        renewed certificate changes nothing. A fault is said and never raised, because the pairing
        or its end stands without this step; the next call tries again.

        Args:
            reconcile: Refresh the actual listeners after a role change or withdrawal, even if the
                settings lost the record that this machine's ports closed.

        Returns:
            str | None: Why a port did not close or open; None when they are as they should be.
        """
        from dreamference.node.node_settings import NodeSettings

        on, closed = cls.on(), NodeSettings.read_value(CLOSED) is True
        faults: list[str] = []

        def tried(step: Callable[[], object], left: str = "") -> None:
            """One step that fails keeps no other port open."""
            try:
                step()
            except Exception as error:  # noqa: BLE001 - see above
                faults.append(str(error))
                sys.stderr.write((left or PORT_LEFT).format(error=error))

        tried(lambda: cls._keep(on))
        if not on and not closed and not reconcile:
            return "; ".join(faults) or None
        from dreamference.vllm_server.model_gate import GATE_DIR, ModelGate

        search = moved = False

        def move_search() -> None:
            nonlocal search, moved
            search, moved = cls._move_search()

        if GATE_DIR.is_dir():
            tried(ModelGate.write_node_info)
        if on != closed or reconcile:
            tried(NodeSettings.advertise)  # as a node of that primary, or as a machine of its own
        tried(move_search, SEARCH_LEFT_OPEN if on else SEARCH_LEFT_CLOSED)
        if not faults and (moved or on != closed):
            cls._tell(on=on, search=search)
        cls._move_forge()
        if on != closed and not faults:
            NodeSettings.write_value(CLOSED, True if on else None)
        return "; ".join(faults) or None

    @staticmethod
    def _keep(on: bool) -> None:
        """Keeps that a pairing closed this machine, or that none does."""
        path = ClusterTls.directory() / PAIRED_FILE
        if not on:
            path.unlink(missing_ok=True)
        elif not path.is_file():
            ClusterTls.write(path, b"")

    @staticmethod
    def _move_forge() -> None:
        """Retire a legacy secondary forge or refresh the primary forge bindings."""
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
            also = f", and {SEARCH_HERE.format(search=SEARXNG_HOST_PORT)}" if search else ""
            text = NOTICE.format(primary=NodeSettings.primary_name(), also=also)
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
