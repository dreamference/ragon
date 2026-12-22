"""The exec-server registry's grant for one harness (V23); stdlib only, staged beside the gate."""

import importlib
import secrets
from dataclasses import dataclass, field
from typing import TYPE_CHECKING, Final

if TYPE_CHECKING:
    from dreamference.vllm_server.model_gate_control import WsLink
else:
    try:
        control = importlib.import_module("dreamference.vllm_server.model_gate_control")
    except ImportError:
        control = importlib.import_module("model_gate_control")
    WsLink = control.WsLink

TICKET_BYTES: Final[int] = 32


@dataclass
class Harness:
    """One short-lived grant bound to the harness's Noise public key."""

    key: dict[str, str]
    deadline: float
    ticket: str = field(default_factory=lambda: secrets.token_urlsafe(TICKET_BYTES))
    authorization: str = field(default_factory=lambda: secrets.token_urlsafe(TICKET_BYTES))
    link: WsLink | None = None
