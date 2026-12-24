"""The exec-server registry's record of one executor (V23); stdlib only, staged beside the gate."""

import importlib
import secrets
from dataclasses import dataclass, field
from typing import TYPE_CHECKING, Final

if TYPE_CHECKING:
    from dreamference.vllm_server.model_gate_control import WsLink
    from dreamference.vllm_server.model_gate_exec_harness import TICKET_BYTES, Harness
else:
    try:
        control = importlib.import_module("dreamference.vllm_server.model_gate_control")
        harness_module = importlib.import_module("dreamference.vllm_server.model_gate_exec_harness")
    except ImportError:
        control = importlib.import_module("model_gate_control")
        harness_module = importlib.import_module("model_gate_exec_harness")
    WsLink = control.WsLink
    Harness = harness_module.Harness
    TICKET_BYTES = harness_module.TICKET_BYTES

PROFILE: Final[str] = "noise_hybrid_ik_v1"


@dataclass
class Executor:
    """An account-scoped registration and its current rendezvous sockets."""

    environment_id: str
    key: dict[str, str]
    deadline: float
    registration_id: str = field(default_factory=lambda: secrets.token_urlsafe(TICKET_BYTES))
    ticket: str = field(default_factory=lambda: secrets.token_urlsafe(TICKET_BYTES))
    link: WsLink | None = None
    harness: Harness | None = None

    def reply(self) -> dict:
        """The identity shared by both endpoints of the Noise handshake."""
        return {
            "environment_id": self.environment_id,
            "executor_registration_id": self.registration_id,
            "security_profile": PROFILE,
        }
