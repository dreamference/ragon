"""Contract for an allowlisted action in the reversible host setup plan."""

from collections.abc import Callable
from dataclasses import dataclass

from dreamference.vllm_server.setup_record import SetupValue


@dataclass(frozen=True)
class SetupTarget:
    """One typed adapter action. Only this registry can resolve a journal target."""

    read: Callable[[], SetupValue]
    write: Callable[[SetupValue], None]
    valid_inverse: Callable[[SetupValue, SetupValue], bool]
    propose: Callable[[SetupValue], tuple[SetupValue, str]]
    scope: str
    restart: bool = False
    missing_ok: bool = False
    persistent_target: str | None = None
