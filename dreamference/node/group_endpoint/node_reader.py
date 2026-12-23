"""What `NodeStates` needs of the check it is given."""

from typing import Protocol

from dreamference.node.group_endpoint.node_report import NodeReport
from dreamference.node.group_endpoint.placement_step import PlacementStep


class NodeReader(Protocol):
    """The check of a node: `ReportReader`, or a stand-in."""

    async def read(self, node_id: str, host: str, port: int) -> tuple[NodeReport, PlacementStep]:
        """Ask a node for its report.

        Raises:
            NodeReportError: The node gave no report.
            ClusterTlsError: The primary has no usable certificate.
        """
        ...

    def forget(self, node_id: str) -> None:
        """Forget a removed node."""
