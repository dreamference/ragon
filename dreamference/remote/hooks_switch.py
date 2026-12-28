"""What the hooks listener's switch, `hooks.json`, says about a name (`RemoteHooks` reads and writes it)."""

from typing import NamedTuple


class HooksSwitch(NamedTuple):
    """The listener's switch, `hooks.json`, as evidence of whether a name is closed."""

    closed: bool  # it says off, or there is none; `enabled: null` is a closing nobody confirmed yet
    name: str | None = None  # the name it is for, unless it says off

    def other(self, name: object) -> str | None:
        """The name it is for when that is not `name`."""
        same = isinstance(name, str) and (self.name or "").lower() == name.lower()
        return None if same else self.name


__all__ = ["HooksSwitch"]
