"""What a node is told about its place in a set of nodes (REMOTE_SESSIONS §7.2)."""

from dataclasses import dataclass, field

from dreamference.node.node_placement_record import NodeRecord
from dreamference.vllm_server.model_gate_placement import DEFAULT_CAPACITY


@dataclass
class Provision:
    """What a node is told: its own id and role, and the other nodes it dials."""

    node_id: str
    role: str
    capacity: int = DEFAULT_CAPACITY
    models: list[str] | None = None
    # A primary lists its secondaries here; a secondary lists exactly one entry, the primary.
    others: list[NodeRecord] = field(default_factory=list)
