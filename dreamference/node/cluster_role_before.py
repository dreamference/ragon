"""What a machine was in its cluster before a command that may change it (`cluster_archive.py`)."""

from typing import NamedTuple

from dreamference.node.node_settings import NodeSettings


class ClusterRoleBefore(NamedTuple):
    """The primary the machine followed, and whether it was a primary itself."""

    followed: str | None
    was_primary: bool

    def changed(self) -> bool:
        """Whether the machine follows another primary by now, or has become a primary."""
        return NodeSettings.pinned_primary() != self.followed or (
            NodeSettings.auth_primary() and not self.was_primary
        )
