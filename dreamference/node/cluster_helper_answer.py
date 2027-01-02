"""What the root helper answers to `ClusterAuthority`, with the warning of that one answer."""

from typing import Self


class HelperAnswer(str):
    """What the helper answered, with what it warned about in that very answer."""

    warning: str

    def __new__(cls, text: str, warning: str = "") -> Self:
        """Makes it from the helper's two outputs."""
        made = super().__new__(cls, text)
        made.warning = warning
        return made


__all__ = ["HelperAnswer"]
