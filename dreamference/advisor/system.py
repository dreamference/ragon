"""The text-only switch: the host's default boot target, changed reversibly (rulings 22, 40)."""

import re
from typing import Final, Protocol

TEXT_TARGET: Final[str] = "multi-user.target"
DESKTOP_TARGET: Final[str] = "graphical.target"

_TARGET_RE: Final = re.compile(r"[A-Za-z0-9][A-Za-z0-9:_.@-]{0,62}\.target")
_PEER_RE: Final = re.compile(r"[A-Za-z0-9][A-Za-z0-9._-]{0,252}")


def valid_target(target: object) -> bool:
    """True for a plain systemd target name (no option, path or space)."""
    return isinstance(target, str) and _TARGET_RE.fullmatch(target) is not None


def valid_peer(peer: object) -> bool:
    """True for a plain host name (letters, digits, dot, dash, underscore)."""
    return isinstance(peer, str) and _PEER_RE.fullmatch(peer) is not None


class HostSystem(Protocol):
    """The host's boot target."""

    def default_target(self) -> str:
        """The current default target."""

    def set_default_target(self, target: str) -> None:
        """Sets the default target."""
