"""The primary asks its nodes for their reports and forgets the histories they dropped (R66)."""

import asyncio
import ssl
from collections.abc import Callable
from pathlib import Path
from typing import Final

from dreamference.node.cluster_tls import ClusterTls, Generation
from dreamference.node.group_endpoint.node_report import NodeReport
from dreamference.node.group_endpoint.node_report_error import (
    NOT_A_REPORT,
    REFUSED,
    TURNED_AWAY,
    UNREACHABLE,
    NodeReportError,
)
from dreamference.node.group_endpoint.placement import Placement
from dreamference.node.group_endpoint.placement_step import PlacementStep

REPORT_PATH: Final[str] = "/ragon/v1/load"
SEEN_HEADER: Final[str] = "ragon-histories-seen"
KEYS_HEADER: Final[str] = "ragon-thinking-keys"
# The limit of one check (OP41).
LIMIT_S: Final[float] = 2.0
MAX_REPORT: Final[int] = 1 << 20
HTTP_OK: Final[bytes] = b" 200 "

# The signing keys to send to a node that holds the ones with these ids; empty for none.
KeysFor = Callable[[list[str]], str]


class ReportReader:
    """Asks nodes, one connection per question, and remembers what it has read of each."""

    def __init__(self, placement: Placement, folder: Path | None = None) -> None:
        """Create a reader that has read nothing yet.

        Args:
            placement: The policy whose session table the reports change.
            folder: The primary's certificates; `ClusterTls.directory()` unless named.
        """
        # The signing keys a node lacks (`FrontDoor.hand_keys`); without it none are sent.
        self.keys_for: KeysFor | None = None
        self._keys: dict[str, str] = {}
        self._placement = placement
        self._folder = folder
        self._seen: dict[str, str] = {}
        self._context: tuple[Generation, ssl.SSLContext] | None = None

    async def read(
        self, node_id: str, host: str, port: int, limit_s: float = LIMIT_S
    ) -> tuple[NodeReport, PlacementStep]:
        """Ask one node, and drop the sessions whose history it dropped from the session table.

        What was read is acknowledged with the next question to the node, so a report that got
        lost is told again, and so is one with a drop that a crossing request held up. One question
        to a node at a time.

        Args:
            node_id: The node; its certificate must carry the name made from it.
            host: Its address.
            port: Its link port (`ModelGate.link_port` of its model port).
            limit_s: How long the whole question may take.

        Returns:
            The report, and what the placement policy does now that sessions have no home.

        Raises:
            NodeReportError: The node gave no report.
            ClusterTlsError: This primary has no usable certificate.
        """
        asked_at = self._placement.sent
        report = NodeReport.parse(await self._ask(node_id, host, port, limit_s))
        step, kept = self._placement.histories_dropped(node_id, report.dropped, asked_at)
        if report.seen and not kept:
            self._seen[node_id] = report.seen
        # Sent with the next question, and again until the node's report names them.
        self._keys.pop(node_id, None)
        held = report.thinking_keys
        if self.keys_for is not None and held is not None and (keys := self.keys_for(list(held))):
            self._keys[node_id] = keys
        return report, step

    def forget(self, node_id: str) -> None:
        """Forget a removed node."""
        self._seen.pop(node_id, None)
        self._keys.pop(node_id, None)

    async def _ask(self, node_id: str, host: str, port: int, limit_s: float) -> bytes:
        name = ClusterTls.node_name(node_id)
        lines = [f"GET {REPORT_PATH} HTTP/1.1", f"host: {name}", "connection: close"]
        if node_id in self._seen:
            lines.append(f"{SEEN_HEADER}: {self._seen[node_id]}")
        if node_id in self._keys:
            lines.append(f"{KEYS_HEADER}: {self._keys[node_id]}")
        context = self._tls()
        writer = None
        head = b""
        try:
            async with asyncio.timeout(limit_s):
                reader, writer = await asyncio.open_connection(
                    host, port, ssl=context, server_hostname=name, limit=MAX_REPORT
                )
                writer.write("\r\n".join([*lines, "", ""]).encode("latin-1"))
                head = await reader.readuntil(b"\r\n\r\n")
                body = await reader.read(MAX_REPORT) if HTTP_OK in head[:16] else b""
                while body and not reader.at_eof() and len(body) < MAX_REPORT:
                    body += await reader.read(MAX_REPORT)
        except ssl.SSLError as error:
            # In TLS 1.3 a refused primary learns it only when it reads.
            raise NodeReportError(REFUSED) from error
        except (ConnectionError, asyncio.IncompleteReadError) as error:
            # A node's port turns a certificate away without the TLS alert: asyncio just closes.
            turned_away = writer is not None and not head and not getattr(error, "partial", b"")
            raise NodeReportError(TURNED_AWAY if turned_away else UNREACHABLE) from error
        except (OSError, TimeoutError) as error:
            raise NodeReportError(UNREACHABLE) from error
        except asyncio.LimitOverrunError as error:
            raise NodeReportError(NOT_A_REPORT) from error
        finally:
            if writer is not None:
                writer.transport.abort()
        return body

    def _tls(self) -> ssl.SSLContext:
        """The primary's context, made anew when its certificate or the trust changed."""
        generation = ClusterTls.generation(self._folder)
        if self._context is None or self._context[0] != generation:
            self._context = (generation, ClusterTls.primary_client_context(self._folder))
        return self._context[1]
