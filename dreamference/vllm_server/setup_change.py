"""One observed setting and the operation displayed for it."""

from dataclasses import dataclass

from dreamference.vllm_server.setup_record import SetupValue


@dataclass(frozen=True)
class SetupChange:
    """An observed value and proposed operation bound to a setup preview."""

    target: str
    current: SetupValue
    wanted: SetupValue
    operation: str
    reason: str = ""
