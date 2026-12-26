"""What `remote.json` says about the hooks name, judged once for every command that asks.

`hooks_name` is the open name; `hooks_cleanup` is what `hooks off` needs: the name, the marker of the
DNS records `on` made, and every record it displaced. A key that is there and holds something else is
malformed, never absent.
"""

from collections.abc import Mapping
from dataclasses import dataclass
from typing import Any, Final

from dreamference.remote.remote_record_error import RemoteRecordError

NAME_KEY: Final[str] = "hooks_name"
CLEANUP_KEY: Final[str] = "hooks_cleanup"
DATA_KEY: Final[str] = "data"  # what a CAA record has in place of the content
# The kinds of DNS records `on` displaces and `off` puts back.
RECORD_KINDS: Final[tuple[str, ...]] = ("A", "AAAA", "CAA")


@dataclass(frozen=True)
class RemoteHooksRecord:
    """The hooks fields of one `remote.json`."""

    name: str | None  # `hooks_name`, when it holds a name
    cleanup: dict[str, Any] | None  # `hooks_cleanup`, when it has all that `off` puts back
    cleanup_name: str | None  # the name it gives, also when the rest of it is malformed
    name_malformed: bool
    cleanup_malformed: bool

    @classmethod
    def of(cls, record: Mapping[str, Any] | None) -> "RemoteHooksRecord":
        """The judgement on `remote.json`.

        Args:
            record: `remote.json`, or None when there is none.

        Returns:
            RemoteHooksRecord: What it says; the cleanup record is the same object, not a copy.
        """
        held = record or {}
        name, cleanup = cls._text(held.get(NAME_KEY)), held.get(CLEANUP_KEY)
        whole = cls._whole(cleanup)
        return cls(
            name=name,
            cleanup=cleanup if whole else None,
            cleanup_name=cls._text(cleanup.get("name")) if isinstance(cleanup, dict) else None,
            name_malformed=NAME_KEY in held and name is None,
            cleanup_malformed=CLEANUP_KEY in held and not whole,
        )

    @staticmethod
    def _text(value: object) -> str | None:
        return value if isinstance(value, str) and value else None

    @classmethod
    def _whole(cls, cleanup: object) -> bool:
        if not isinstance(cleanup, dict):
            return False
        name, removed = cls._text(cleanup.get("name")), cleanup.get("removed")
        return (
            name is not None
            and cls._text(cleanup.get("marker")) is not None
            and isinstance(removed, dict)
            and all(cls.restorable(item, name) for item in removed.values())
        )

    @staticmethod
    def restorable(item: object, name: str) -> bool:
        """Whether `off` can put this DNS record back.

        Args:
            item: The provider's payload, as `on` writes it down.
            name: The hooks name.

        Returns:
            bool: True for a record of that name, of a kind that `on` displaces, with its value.
        """
        if not isinstance(item, dict) or item.get("name") != name:
            return False
        structured = DATA_KEY in item
        value = item[DATA_KEY] if structured else item.get("content")
        return (
            item.get("type") in RECORD_KINDS
            and isinstance(value, dict if structured else str)
            and bool(value)
        )

    @property
    def any_name(self) -> str | None:
        """The name to close: the open one, else the one the cleanup record still gives."""
        return self.name or self.cleanup_name

    @property
    def recorded(self) -> bool:
        """Whether there is anything about a hooks name at all, malformed or not."""
        return bool(
            self.name or self.name_malformed or self.cleanup is not None or self.cleanup_malformed
        )

    @property
    def active(self) -> bool | None:
        """Whether the cleanup record says open; None when it says neither.

        One that never was open (`on --staging`) has no `active`.
        """
        state = (self.cleanup or {}).get("active", False)
        return state if isinstance(state, bool) else None

    @property
    def fault(self) -> str | None:
        """Why nothing but `hooks off` may go on with this record; None for a sound one."""
        if self.name_malformed:
            return f"{NAME_KEY} in remote.json is malformed"
        if self.cleanup_malformed or self.active is None:
            return f"{CLEANUP_KEY} in remote.json is malformed"
        if self.cleanup is None:
            return None
        if self.name is None:
            return f"{CLEANUP_KEY} in remote.json says open without a name" if self.active else None
        if self.name != self.cleanup_name:
            return f"{CLEANUP_KEY} in remote.json belongs to {self.cleanup_name}"
        return None

    @classmethod
    def box_name(cls, record: Mapping[str, Any] | None) -> str | None:
        """The hooks name whose rule the box keeps when its files are written again.

        Args:
            record: `remote.json`, or None when there is none.

        Returns:
            str | None: The name, or None when none is recorded.

        Raises:
            RemoteRecordError: `hooks_name` is there and holds no name: the rule would go unsaid.
        """
        held = cls.of(record)
        if held.name_malformed:
            raise RemoteRecordError(f"{held.fault}: run `ragon-admin remote hooks off`")
        return held.name


__all__ = ["CLEANUP_KEY", "DATA_KEY", "NAME_KEY", "RECORD_KINDS", "RemoteHooksRecord"]
