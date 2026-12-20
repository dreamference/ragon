"""The text-only switch: the host's default boot target, changed reversibly (rulings 22, 40)."""

import re
from typing import Final, Protocol

TEXT_TARGET: Final[str] = "multi-user.target"
DESKTOP_TARGET: Final[str] = "graphical.target"
_TARGET_NAME: Final[re.Pattern[str]] = re.compile(r"[A-Za-z0-9][A-Za-z0-9:_.\\@-]{0,100}\.target")


def check_target(name: object) -> str:
    """Returns `name` when it is a plain systemd target unit name.

    Raises:
        RuntimeError: For anything else (an option, a path, another unit type, a non-string).
    """
    if not isinstance(name, str) or not _TARGET_NAME.fullmatch(name):
        raise RuntimeError(f"not a valid systemd target name: {name!r}")
    return name


class HostSystem(Protocol):
    """The host's boot target."""

    def default_target(self) -> str:
        """The current default target."""

    def set_default_target(self, target: str) -> None:
        """Sets the default target."""
