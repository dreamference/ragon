"""What `remote.json` says about the hooks name, judged once for every command that asks.

`hooks_name` is the open name; `hooks_cleanup` is what `hooks off` needs: the name, the marker of the
DNS records `on` made, and every record it displaced. A key that is there and holds something else is
malformed, never absent; `RemoteRecordSchema` has the rules.
"""

from collections.abc import Mapping
from dataclasses import dataclass
from typing import Any, Final

from dreamference.remote.remote_record_error import RemoteRecordError
from dreamference.remote.remote_record_schema import ACTIVE, RemoteRecordSchema
from dreamference.remote.remote_settings import RemoteSettings

NAME_KEY: Final[str] = "hooks_name"
CLEANUP_KEY: Final[str] = "hooks_cleanup"
# The kinds of DNS records `on` displaces and `off` puts back.
RECORD_KINDS: Final[tuple[str, ...]] = tuple(RemoteRecordSchema.SAVED)


@dataclass(frozen=True)
class RemoteHooksRecord:
    """The hooks fields of one `remote.json`."""

    name: str | None  # `hooks_name`, when it holds a name
    cleanup: dict[str, Any] | None  # `hooks_cleanup`, when it has all that `off` puts back
    cleanup_name: str | None  # the name it gives, also when the rest of it is malformed
    name_malformed: bool
    cleanup_fault: str | None  # the field that `off` cannot do without, when it is malformed
    active: bool | None  # whether the cleanup record says open; None when that is malformed

    @classmethod
    def of(cls, record: Mapping[str, Any] | None) -> "RemoteHooksRecord":
        """The judgement on `remote.json`.

        Args:
            record: `remote.json`, or None when there is none.

        Returns:
            RemoteHooksRecord: What it says; the cleanup record is the same object, not a copy.
        """
        held = record or {}
        name, cleanup = cls._name(held, held.get(NAME_KEY)), held.get(CLEANUP_KEY)
        journal = cleanup if isinstance(cleanup, dict) else {}
        cleanup_name = cls._name(held, journal.get("name"))
        fault = None
        if journal and cleanup_name is None:
            fault = f"{CLEANUP_KEY}.name"
        elif CLEANUP_KEY in held:
            fault = RemoteRecordSchema.journal_fault(cleanup, CLEANUP_KEY)
        # One that never was open (`on --staging`) has no `active`.
        state = journal.get(ACTIVE, False)
        return cls(
            name=name,
            cleanup=journal if CLEANUP_KEY in held and fault is None else None,
            cleanup_name=cleanup_name,
            name_malformed=NAME_KEY in held and name is None,
            cleanup_fault=fault,
            active=state if RemoteRecordSchema.JOURNAL[ACTIVE].accepts(state) else None,
        )

    @staticmethod
    def _name(record: Mapping[str, Any], value: object) -> str | None:
        """A name that `off` may delete everything of: never the box's own or the relay's."""
        if not isinstance(value, str) or not RemoteRecordSchema.HOOKS[NAME_KEY].accepts(value):
            return None
        others = {str(record.get(key)).lower() for key in ("dns_name", "relay_name")}
        return None if value.lower() in others else value

    @property
    def cleanup_malformed(self) -> bool:
        """Whether `off` cannot put the DNS records back from the cleanup record that is there."""
        return self.cleanup_fault is not None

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
    def malformed(self) -> str | None:
        """The field that breaks its rule, None for none: only `hooks off` may write over it."""
        if self.name_malformed:
            return NAME_KEY
        return self.cleanup_fault or (f"{CLEANUP_KEY}.{ACTIVE}" if self.active is None else None)

    @property
    def fault(self) -> str | None:
        """Why no hooks name can be opened, kept or renewed with this record; None for a sound one."""
        if self.malformed:
            return f"{self.malformed} in remote.json is malformed"
        if self.cleanup is None:
            return None
        if self.name is None:
            return f"{CLEANUP_KEY} in remote.json says open without a name" if self.active else None
        if self.name != self.cleanup_name:
            return f"{CLEANUP_KEY} in remote.json belongs to {self.cleanup_name}"
        return None

    @classmethod
    def sound(cls, record: Mapping[str, Any] | None) -> "RemoteHooksRecord":
        """The judgement for a command that goes on only when no hooks field is malformed.

        Args:
            record: `remote.json`, or None when there is none.

        Returns:
            RemoteHooksRecord: What it says.

        Raises:
            RemoteRecordError: A hooks field of it, or the listener's switch, is malformed.
        """
        held = cls.of(record)
        try:
            if held.malformed:
                raise RemoteRecordError(held.fault)
            if record is not None:
                RemoteSettings.read_switch()
        except RemoteRecordError as error:
            raise RemoteRecordError(f"{error}: run `ragon-admin remote hooks off`") from error
        return held


__all__ = ["CLEANUP_KEY", "NAME_KEY", "RECORD_KINDS", "RemoteHooksRecord"]
