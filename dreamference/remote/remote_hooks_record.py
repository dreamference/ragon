"""What `remote.json` says about the hooks name, judged once for every command that asks.

`hooks_name` is the open name; `hooks_cleanup` is what `hooks off` needs: the name, the marker of the
DNS records `on` made, and every record it displaced. A key that is there and holds something else is
malformed, never absent; `RemoteRecordSchema` has the rules.

The listener's switch, `hooks.json`, is judged with it. A name is off when both files are absent or
neither says open; when they disagree, only `hooks off` goes on.
"""

from collections.abc import Mapping
from dataclasses import dataclass
from typing import Any, Final

from dreamference.remote.remote_record_error import RemoteRecordError
from dreamference.remote.remote_record_rule import RemoteRecordRule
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
    relay_took: str | None  # the name, when an earlier version's `certificate relay` took it too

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
        cleanup_name = cls._name(held, journal.get("name"), RemoteRecordSchema.JOURNAL["name"])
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
            relay_took=cls._relay_took(held),
        )

    @staticmethod
    def _relay_took(record: Mapping[str, Any]) -> str | None:
        """The hooks name when it is the relay's too and nothing else about it is malformed."""
        name = record.get(NAME_KEY)
        if not isinstance(name, str) or name != record.get("relay_name"):
            return None
        if CLEANUP_KEY not in record:
            return name
        journal = record[CLEANUP_KEY]
        sound = (
            RemoteRecordSchema.journal_fault(journal, CLEANUP_KEY) is None
            and journal["name"] == name
            and isinstance(journal.get(ACTIVE, False), bool)
        )
        return name if sound else None

    @classmethod
    def trusted(cls, record: Mapping[str, Any], value: object) -> str | None:
        """A name whose certificate files and DNS records `off` may take away.

        Args:
            record: `remote.json`.
            value: The name a file gives.

        Returns:
            str | None: The name; None when it can be no public one, or is the box's or the relay's.
        """
        return cls._name(record, value)

    @staticmethod
    def _name(
        record: Mapping[str, Any],
        value: object,
        rule: RemoteRecordRule = RemoteRecordSchema.HOOKS[NAME_KEY],
    ) -> str | None:
        """A name that the rule takes, and that is neither the box's own nor the relay's."""
        if not isinstance(value, str) or not rule.accepts(value):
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
        if self.relay_took:
            return (
                f"{self.relay_took} is the hooks name and the relay's name: run "
                "`ragon-admin remote certificate relay-off` first"
            )
        if self.malformed:
            return f"{self.malformed} in remote.json is malformed"
        if self.cleanup is None:
            return None
        if self.name is None:
            return f"{CLEANUP_KEY} in remote.json says open without a name" if self.active else None
        if self.name != self.cleanup_name:
            return f"{CLEANUP_KEY} in remote.json belongs to {self.cleanup_name}"
        return None

    @property
    def says_open(self) -> bool:
        """Whether `remote.json` has the name as open; without a cleanup record it does."""
        return self.name is not None and (self.cleanup is None or self.active is True)

    def disagreement(self, there: bool, switch: Mapping[str, Any] | None) -> str | None:
        """How the listener's switch contradicts this record.

        Args:
            there: Whether there is a `remote.json`.
            switch: `hooks.json`, sound, or None when there is none.

        Returns:
            str | None: What does not fit, or None: both say open, neither does, or a step of `on`
            or `off` failed and the switch is off (`RemoteHooks.stays_closed`).
        """
        if switch is None:
            missing = f"remote.json says {self.name} is open and hooks.json is missing"
            return missing if self.says_open else None
        if not there:
            return "hooks.json is there and remote.json is missing"
        if switch["enabled"] is not True:
            return None
        if not self.says_open:
            return f"hooks.json says {switch['name']} is open and remote.json does not"
        if str(switch["name"]).lower() != str(self.name).lower():
            return f"hooks.json is for {switch['name']} and remote.json for {self.name}"
        return None

    @classmethod
    def sound(cls, record: Mapping[str, Any] | None) -> "RemoteHooksRecord":
        """The judgement for a command that goes on only when both files are sound and agree.

        Args:
            record: `remote.json`, or None when there is none.

        Returns:
            RemoteHooksRecord: What it says.

        Raises:
            RemoteRecordError: A hooks field of it, or the listener's switch, is malformed, or the
                two do not say the same.
        """
        held = cls.of(record)
        try:
            if held.malformed:
                raise RemoteRecordError(held.fault)
            odd = held.disagreement(record is not None, RemoteSettings.read_switch_record())
            if odd is not None:
                raise RemoteRecordError(odd)
        except RemoteRecordError as error:
            raise RemoteRecordError(f"{error}: run `ragon-admin remote hooks off`") from error
        return held


__all__ = ["CLEANUP_KEY", "NAME_KEY", "RECORD_KINDS", "RemoteHooksRecord"]
