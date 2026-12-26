"""What remote.json, the hooks journal in it and hooks.json may hold: one schema for every reader.

A field that is there and breaks its rule is malformed, never absent, and so is a needed field that is
missing. A field without a rule is a later version's: it is kept as it is, except in a saved DNS
record, which the provider must take back whole. The writers obey the same rules.
"""

import ipaddress
import json
import math
import re
from collections.abc import Mapping
from typing import Any, Final

from dreamference.remote.remote_record_rule import RemoteRecordRule as Rule

# A DNS label as hostnames use it: ASCII letters, digits and hyphens, never a hyphen at either end
# (a leading one would read as an option where the name becomes an argument), 63 characters at most.
DNS_LABEL: Final[re.Pattern[str]] = re.compile(r"[A-Za-z0-9](?:[A-Za-z0-9-]{0,61}[A-Za-z0-9])?")
MAX_DNS_NAME: Final[int] = 253
BOX_LABELS: Final[int] = 2  # a label and a domain
OWN_LABELS: Final[int] = 3  # a label and a registrable domain
CAA_TAG: Final[re.Pattern[str]] = re.compile(r"[A-Za-z0-9]+")
CAA_FLAGS_MAX: Final[int] = 255
TTL_MAX: Final[int] = 86400
PORT_MIN: Final[int] = 1024  # the listener is an unprivileged process
PORT_MAX: Final[int] = 65535
ACTIVE: Final[str] = "active"  # of the journal: whether the name is open
CAA: Final[str] = "CAA"
DATA: Final[str] = "data"  # what a CAA record has in place of the content


class RemoteRecordSchema:
    """The rules of every field, the strict decoder, and which field breaks its rule."""

    # -- decoding ----------------------------------------------------------------------------------

    @classmethod
    def decode(cls, text: str | bytes) -> Any:  # noqa: ANN401
        """Parses JSON as the standard has it.

        Args:
            text: The JSON text.

        Returns:
            Any: What it holds.

        Raises:
            ValueError: It is not JSON, holds `NaN`, `Infinity` or a number too large for one, or names
                a key twice.
        """
        return json.loads(
            text,
            parse_constant=cls._no_constant,
            parse_float=cls._finite,
            object_pairs_hook=cls._object,
        )

    @staticmethod
    def _no_constant(token: str) -> float:
        raise ValueError(f"{token} is no JSON")

    @staticmethod
    def _finite(token: str) -> float:
        value = float(token)
        if not math.isfinite(value):
            raise ValueError("a number is too large")
        return value

    @staticmethod
    def _object(pairs: list[tuple[str, Any]]) -> dict[str, Any]:
        value = dict(pairs)
        if len(value) != len(pairs):
            raise ValueError("a key is there twice")
        return value

    # -- kinds of values ---------------------------------------------------------------------------

    @classmethod
    def is_name(cls, value: object, labels: int = 1) -> bool:
        """Whether this is a DNS name of at least so many labels; an address is none.

        Args:
            value: What a field holds.
            labels: The fewest labels.

        Returns:
            bool: True for a name; one trailing dot is allowed.
        """
        return (
            cls.readable_name(value, labels)
            and not str(value).removesuffix(".").rpartition(".")[2].isdigit()
        )

    @staticmethod
    def readable_name(value: object, labels: int = 1) -> bool:
        """Whether a record may hold this name; `is_name` says whether it can be a public one.

        A private overlay domain may end in a number, and `hooks on` of an earlier version wrote its
        journal before it asked the provider for the zone. Nothing is ever deleted by such a name.

        Args:
            value: What a field holds.
            labels: The fewest labels.

        Returns:
            bool: True for dotted DNS labels; one trailing dot is allowed.
        """
        if not isinstance(value, str) or len(value) > MAX_DNS_NAME:
            return False
        parts = value.removesuffix(".").split(".")
        return len(parts) >= labels and all(DNS_LABEL.fullmatch(part) for part in parts)

    @classmethod
    def _overlay_name(cls, value: object) -> bool:
        return cls.readable_name(value) and not cls._address(value, ipaddress.IPv4Address)

    @classmethod
    def _box_name(cls, value: object) -> bool:
        return cls.is_name(value, BOX_LABELS) and not str(value).endswith(".")

    @classmethod
    def _own_name(cls, value: object) -> bool:
        return cls.is_name(value, OWN_LABELS) and not str(value).endswith(".")

    @classmethod
    def _journal_name(cls, value: object) -> bool:
        return cls.readable_name(value, OWN_LABELS) and not str(value).endswith(".")

    @staticmethod
    def _text(value: object) -> bool:
        return isinstance(value, str) and bool(value.strip())

    @staticmethod
    def _flag(value: object) -> bool:
        return isinstance(value, bool)

    @staticmethod
    def _whole(value: object, low: int, high: int) -> bool:
        return type(value) is int and low <= value <= high  # neither True nor 300.0

    @staticmethod
    def _address(value: object, family: type) -> bool:
        if not isinstance(value, str):
            return False
        try:
            family(value)
        except ValueError:
            return False
        return True

    @staticmethod
    def ssh_problem(ssh_to: str) -> str | None:
        """Why a text cannot be the SSH destination of the box, if it cannot.

        Args:
            ssh_to: What `--ssh` named, or what the record holds.

        Returns:
            str | None: Why it will not do, or None. An address is refused: nothing in remote access
            writes one down, so the user names the box by a `Host` alias instead.
        """
        if not ssh_to or any(c.isspace() for c in ssh_to) or ssh_to.startswith("-"):
            return f"{ssh_to!r} is not an SSH destination."
        host = ssh_to.rpartition("@")[2].strip("[]")
        try:
            ipaddress.ip_address(host)
        except ValueError:
            return None
        return (
            f"{ssh_to!r} is an address, and remote access writes no address down. "
            "Give the box a Host alias in ~/.ssh/config and name that."
        )

    # -- the rules ---------------------------------------------------------------------------------

    # remote.json without the hooks fields. No command repairs one of these.
    BOX: Final[Mapping[str, Rule]] = {
        "dns_name": Rule(lambda v: RemoteRecordSchema._box_name(v), needed=True),
        "ssh": Rule(lambda v: isinstance(v, str) and RemoteRecordSchema.ssh_problem(v) is None),
        "overlay_name": Rule(lambda v: RemoteRecordSchema._overlay_name(v)),
        "overlay_domain": Rule(lambda v: RemoteRecordSchema._overlay_name(v)),
        "ca_scope": Rule(lambda v: RemoteRecordSchema.is_name(v)),
        "netbird_version": Rule(lambda v: RemoteRecordSchema._text(v)),
        "set_up": Rule(lambda v: RemoteRecordSchema._text(v)),
        "node_peer": Rule(lambda v: RemoteRecordSchema._flag(v)),
        "peer_check_pending": Rule(lambda v: RemoteRecordSchema._flag(v)),
        "box_only": Rule(lambda v: RemoteRecordSchema._flag(v)),
        "public_certificate": Rule(lambda v: RemoteRecordSchema._flag(v)),
        "relay_name": Rule(lambda v: RemoteRecordSchema._own_name(v)),
        "relay_pushed": Rule(lambda v: RemoteRecordSchema._text(v)),
    }
    # What `remote hooks on` adds; `remote hooks off` is the recovery. `RemoteHooksRecord` also asks
    # that the name is neither the box's nor the relay's, whose DNS records `off` must not delete.
    HOOKS: Final[Mapping[str, Rule]] = {
        "hooks_name": Rule(lambda v: RemoteRecordSchema._own_name(v)),
        "hooks_cleanup": Rule(lambda v: isinstance(v, dict)),
    }
    JOURNAL: Final[Mapping[str, Rule]] = {
        "name": Rule(lambda v: RemoteRecordSchema._journal_name(v), needed=True),
        "marker": Rule(lambda v: RemoteRecordSchema._text(v), needed=True),
        "removed": Rule(lambda v: isinstance(v, dict) and "" not in v, needed=True),
        ACTIVE: Rule(lambda v: RemoteRecordSchema._flag(v)),  # `on --staging` leaves it out
    }
    CAA_DATA: Final[Mapping[str, Rule]] = {
        "flags": Rule(lambda v: RemoteRecordSchema._whole(v, 0, CAA_FLAGS_MAX), needed=True),
        "tag": Rule(lambda v: isinstance(v, str) and bool(CAA_TAG.fullmatch(v)), needed=True),
        "value": Rule(lambda v: RemoteRecordSchema._text(v), needed=True),
    }
    # What every saved DNS record has beside its value; the provider writes null for "none".
    _SAVED: Final[Mapping[str, Rule]] = {
        "type": Rule(lambda v: isinstance(v, str), needed=True),  # it picks the rules below
        "name": Rule(lambda v: RemoteRecordSchema._own_name(v), needed=True),
        "ttl": Rule(lambda v: RemoteRecordSchema._whole(v, 1, TTL_MAX)),
        "proxied": Rule(lambda v: RemoteRecordSchema._flag(v)),
        "comment": Rule(lambda v: v is None or isinstance(v, str)),
        "tags": Rule(
            lambda v: v is None or (isinstance(v, list) and all(isinstance(t, str) for t in v))
        ),
        "settings": Rule(lambda v: v is None or isinstance(v, dict)),
    }
    # The kinds of DNS records that `on` displaces and `off` puts back.
    SAVED: Final[Mapping[str, Mapping[str, Rule]]] = {
        "A": {
            **_SAVED,
            "content": Rule(
                lambda v: RemoteRecordSchema._address(v, ipaddress.IPv4Address), needed=True
            ),
        },
        "AAAA": {
            **_SAVED,
            "content": Rule(
                lambda v: RemoteRecordSchema._address(v, ipaddress.IPv6Address), needed=True
            ),
        },
        CAA: {**_SAVED, DATA: Rule(lambda v: isinstance(v, dict), needed=True)},
    }
    # hooks.json, the listener's switch; without `enabled: true` the rest is not read.
    SWITCH: Final[Mapping[str, Rule]] = {
        "enabled": Rule(lambda v: RemoteRecordSchema._flag(v), needed=True),
        "name": Rule(lambda v: RemoteRecordSchema._own_name(v), needed=True),
        "port": Rule(lambda v: RemoteRecordSchema._whole(v, PORT_MIN, PORT_MAX), needed=True),
    }

    # -- judging -----------------------------------------------------------------------------------

    @staticmethod
    def _first(
        rules: Mapping[str, Rule], value: Mapping[str, Any], at: str = "", closed: bool = False
    ) -> str | None:
        """The first field that breaks its rule, with `at` before it; `closed` refuses unknown ones."""
        for name, rule in rules.items():
            if (name in value and not rule.accepts(value[name])) or (
                rule.needed and name not in value
            ):
                return f"{at}{name}"
        unknown = next((name for name in value if name not in rules), None) if closed else None
        return None if unknown is None else f"{at}{RemoteRecordSchema.shown(unknown)}"

    @staticmethod
    def shown(key: str) -> str:
        """A key of a file as a message may print it: no control characters, not endless.

        Args:
            key: The key.

        Returns:
            str: The key, escaped and cut.
        """
        return ascii(key)[1:-1][:64]

    @classmethod
    def box_fault(cls, record: Mapping[str, Any]) -> str | None:
        """The malformed field of remote.json, the hooks fields left out.

        Args:
            record: The object in the file.

        Returns:
            str | None: The field, or None for a sound record.
        """
        return cls._first(cls.BOX, record)

    @classmethod
    def journal_fault(cls, journal: object, at: str) -> str | None:
        """The malformed field of the hooks journal, `active` left out: `off` can do without it.

        Args:
            journal: What `hooks_cleanup` holds.
            at: The journal's own path.

        Returns:
            str | None: The field's path, or None for a journal from which `off` puts all back.
        """
        if not isinstance(journal, dict):
            return at
        rules = {name: rule for name, rule in cls.JOURNAL.items() if name != ACTIVE}
        found = cls._first(rules, journal, f"{at}.")
        if found is not None:
            return found
        for key, saved in journal["removed"].items():
            found = cls.saved_fault(saved, journal["name"], f"{at}.removed.{cls.shown(key)}")
            if found is not None:
                return found
        return None

    @classmethod
    def saved_fault(cls, saved: object, name: str, at: str) -> str | None:
        """The malformed field of a DNS record that `on` saved, or is about to save.

        Args:
            saved: The provider's payload.
            name: The hooks name, which the record must be of.
            at: The record's own path.

        Returns:
            str | None: The field's path, or None for a record that the provider takes back.
        """
        if not isinstance(saved, dict):
            return at
        kind = saved.get("type")
        rules = cls.SAVED.get(kind) if isinstance(kind, str) else None
        if rules is None:
            return f"{at}.type"
        if saved.get("name") != name:
            return f"{at}.name"
        found = cls._first(rules, saved, f"{at}.", closed=True)
        if found is None and DATA in rules:
            found = cls._first(cls.CAA_DATA, saved[DATA], f"{at}.{DATA}.", closed=True)
        return found

    @classmethod
    def listed_fault(cls, record: object, name: str, kind: str) -> str | None:
        """The field of a DNS record in the provider's answer that cannot be read.

        Args:
            record: One entry of the answer.
            name: The name that was asked for.
            kind: The type that was asked for: A, AAAA or CAA.

        Returns:
            str | None: The field, or None for a record that can be compared and named in a request.
        """
        if not isinstance(record, dict):
            return "the entry"
        if not isinstance(record.get("id"), str) or not record["id"]:
            return "id"
        for key, asked in (("name", name), ("type", kind)):
            if str(record.get(key, asked)).lower() != asked.lower():
                return key
        if kind == CAA:
            data = record.get(DATA)
            return cls._first(cls.CAA_DATA, data, f"{DATA}.") if isinstance(data, dict) else DATA
        return None if cls.SAVED[kind]["content"].accepts(record.get("content")) else "content"

    @classmethod
    def switch_fault(cls, settings: Mapping[str, Any]) -> str | None:
        """The malformed field of hooks.json.

        Args:
            settings: The object in the file.

        Returns:
            str | None: The field, or None for a switch that says on or off.
        """
        off = settings.get("enabled") is False
        return None if off else cls._first(cls.SWITCH, settings)


__all__ = ["ACTIVE", "CAA", "DATA", "DNS_LABEL", "MAX_DNS_NAME", "RemoteRecordSchema"]
