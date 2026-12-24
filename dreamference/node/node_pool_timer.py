"""The primary's look at its nodes every minute: `ragon-admin node check` as a user timer (R41, R42).

It is there while this machine is a primary with nodes. A pairing starts it, and so does the start
of the model server, for a cluster that was paired before this release.
"""

from typing import ClassVar, Final

from dreamference.config.unit_log_directives import UnitLogDirectives
from dreamference.node.cluster_certificate_timer import ClusterCertificateTimer
from dreamference.node.node_monitor_service import NodeMonitorService

NAME: Final[str] = "ragon-cluster-nodes"
SERVICE_UNIT: Final[str] = f"{NAME}.service"
TIMER_UNIT: Final[str] = f"{NAME}.timer"
# One for each node that gets the model: a copy takes minutes and must not hold up the others.
MODEL_UNIT: Final[str] = "ragon-cluster-node-model@.service"
HEADER: Final[str] = "# Written by `ragon-admin node check` (FRONTDOOR R41).\n"


class NodePoolTimer(ClusterCertificateTimer):
    """Writes and starts the units."""

    timer: ClassVar[str] = TIMER_UNIT

    @classmethod
    def units(cls) -> dict[str, str]:
        """Returns the text of each unit: the look at all nodes, its timer, the copy to one node."""
        service = f"\n[Service]\n{UnitLogDirectives.block('fleet')}Type=oneshot\n"
        admin = "ExecStart=%h/.local/bin/ragon-admin node check"
        return {
            SERVICE_UNIT: f"{HEADER}[Unit]\nDescription=Ragon cluster: find and test the nodes\n"
            f"{service}TimeoutStartSec=30min\n{admin}\n",
            MODEL_UNIT: f"{HEADER}[Unit]\nDescription=Ragon cluster: give node %i the model\n"
            f"{service}Slice=ragon-batch.slice\nTimeoutStartSec=12h\n{admin} --send-model %i\n",
            TIMER_UNIT: f"{HEADER}[Unit]\nDescription=Ragon cluster: find and test the nodes\n\n"
            "[Timer]\nOnActiveSec=1min\nOnBootSec=1min\nOnUnitInactiveSec=1min\nAccuracySec=5s\n\n"
            "[Install]\nWantedBy=timers.target\n",
        }

    @classmethod
    def look_now(cls) -> bool:
        """Starts the timer if need be, and one look at once; does not wait for it."""
        return (
            cls.install()
            and NodeMonitorService.systemctl("start", "--no-block", SERVICE_UNIT).returncode == 0
        )

    @classmethod
    def send_model(cls, node_id: str) -> bool:
        """Starts the copy to a node; one that runs already goes on."""
        unit = MODEL_UNIT.replace("@", f"@{node_id}")
        return NodeMonitorService.systemctl("start", "--no-block", unit).returncode == 0
