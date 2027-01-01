"""What a secondary keeps of its pairing request, so a stopped command can finish it."""

import json
import os
import tempfile
from dataclasses import asdict, dataclass, fields
from pathlib import Path

from dreamference.node.node_settings import NODE_PAIRING_V2, NodeSettings


@dataclass(frozen=True)
class SecondaryPairingRecord:
    """One submitted request, with the private receipt that alone can read or finish it."""

    address: str
    port: int
    primary_id: str
    ca_fingerprint: str
    node_id: str
    request_id: str
    receipt: str
    public_key: str
    host_key: str
    ssh_user: str
    overlay_name: str = ""
    followed_before: bool = False  # It had chosen this primary before it asked.

    @staticmethod
    def path() -> Path:
        """The record's file, beside this node's role settings."""
        return NodeSettings.path().with_name("pairing-request.json")

    @classmethod
    def read(cls, node_id: str | None) -> "SecondaryPairingRecord | None":
        """Reads the open request of this node.

        Args:
            node_id: This node's id; a record made under another id is not used.

        Returns:
            The record, or None when there is no usable one.
        """
        try:
            data = json.loads(cls.path().read_text(encoding="utf-8"))
        except (OSError, ValueError):
            return None
        kinds = {field.name: field.type for field in fields(cls)}
        if not isinstance(data, dict) or data.get("node_id") != node_id:
            return None
        data.setdefault("followed_before", False)  # a request sent by an earlier release
        if {name: type(value) for name, value in data.items()} != kinds:
            return None
        return cls(**data)

    @classmethod
    def wanted(cls, node_id: str | None) -> bool:
        """Whether this machine takes part in pairing by request.

        The switch says so, or a request that is still open: `ragon-admin node join` sends one
        whatever the switch says, because its user has just asked for it.
        """
        return NodeSettings.features()[NODE_PAIRING_V2] or cls.read(node_id) is not None

    def save(self) -> None:
        """Writes the record whole, readable by this account only."""
        path = self.path()
        path.parent.mkdir(parents=True, exist_ok=True)
        descriptor, staged = tempfile.mkstemp(dir=path.parent)
        try:
            with os.fdopen(descriptor, "w", encoding="utf-8") as file:
                json.dump(asdict(self), file)
                file.flush()
                os.fsync(file.fileno())
            Path(staged).replace(path)
        finally:
            Path(staged).unlink(missing_ok=True)

    @classmethod
    def clear(cls) -> None:
        """Forgets the request: it was finished, refused, cancelled or it expired."""
        cls.path().unlink(missing_ok=True)
