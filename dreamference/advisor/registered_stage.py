"""One registration of the Windows stage with the service manager."""

from pathlib import Path
from typing import NamedTuple


class RegisteredStage(NamedTuple):
    """What identifies a registration: the id of the setup that made it, and what it runs.

    `setup_id` is "" for one that has no valid id, and None where any registration is meant.
    """

    setup_id: str | None
    model: Path
    program: Path
