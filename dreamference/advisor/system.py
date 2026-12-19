"""The text-only switch: the host's default boot target, changed reversibly (rulings 22, 40)."""

from typing import Final, Protocol

TEXT_TARGET: Final[str] = "multi-user.target"
DESKTOP_TARGET: Final[str] = "graphical.target"


class HostSystem(Protocol):
    """The host's boot target."""

    def default_target(self) -> str:
        """The current default target."""

    def set_default_target(self, target: str) -> None:
        """Sets the default target."""
