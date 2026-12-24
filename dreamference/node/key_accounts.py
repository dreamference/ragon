"""The accounts of a node that may have this machine's pairing key, each with its own state (#1756).

A pairing record, and the entry of an open removal, holds a list of them: the account that the record
is of, and `other_accounts`. Each state changes by itself, and whatever holds the list stays until
no account on it may have the key.

| event | not listed | sent | confirmed | taken back |
|---|---|---|---|---|
| `sent`: the key is about to be sent | sent | sent | confirmed | sent (*) |
| `not_taken`: this attempt certainly left none | - | as before it | confirmed | taken back |
| no clear answer, no answer, key refused | - | sent | confirmed | taken back |
| `taken_back`: the node says that it is gone | - | taken back | taken back | taken back |
| `given_up`: a person stops asking | - | not listed | confirmed | taken back |

(*) Confirmed, when the node had answered through its key in that pairing: it is known which machine
it is, and it has the key again.

A node that answers through its key gets a new record (`NodePairing.publish`), which is confirmed and
takes over every other account that `may_have` the key. `given_up` is of the other accounts; the
record's own one goes with the record. Another account that was taken back is not listed any more, and
of one that is listed only `sent` is known here.

Nothing in this module reads or writes a file: each event returns the new entry.
"""

import uuid
from typing import Any, Final

PAIRING_REQUEST: Final[str] = "pairing_request"
# Random, made when a pairing is published; it tells two pairings of one node apart.
MEMBERSHIP: Final[str] = "membership"
# In a record from before the key is sent until the node answers through it: it may have the key.
UNCONFIRMED: Final[str] = "unconfirmed"
UNPAIR_CONFIRMED: Final[str] = "unpair_confirmed"
WIPE_CONFIRMED: Final[str] = "wipe_confirmed"  # the key went with the data
# In a record or a removal entry: the node's other accounts that may have this machine's key, each
# with the `membership` of the attempt that sent it.
OTHER_ACCOUNTS: Final[str] = "other_accounts"
STEPS: Final[str] = "open"  # in a removal entry: the steps that are not done yet
NODE: Final[str] = "node"  # the step that ends with the key of the entry's own account
PIN: Final[str] = "pin"  # the step that forgets the node's host key

# In a record that says false: this release paired the node (`OldWayNodes`).
OLD_WAY: Final[str] = "old_way"
# In the record of an older release's pairing once its node has answered through the key (#1871).
CHECKED: Final[str] = "checked_after_upgrade"

DEFAULT_SSH_PORT: Final[int] = 22
TOKEN: Final[str] = "wipe_token"  # each time the node takes the key it gives a new one

SENT: Final[str] = "sent"
CONFIRMED: Final[str] = "confirmed"
TAKEN_BACK: Final[str] = "taken back"

Entry = dict[str, Any]


class KeyAccounts:
    """Reads and changes the list of one entry."""

    @staticmethod
    def same_pairing(one: Entry | None, other: Entry | None) -> bool:
        """Tells whether two entries are of one pairing.

        Records of an earlier release have no `membership`; they equal only each other.
        """
        if one is None or other is None:
            return False
        return all(one.get(key) == other.get(key) for key in (MEMBERSHIP, PAIRING_REQUEST))

    @staticmethod
    def others(entry: Entry) -> dict[str, str]:
        """Returns the other accounts that may have the key, each with the attempt that sent it."""
        return dict(entry.get(OTHER_ACCOUNTS) or {})

    @staticmethod
    def own_state(entry: Entry) -> str:
        """Returns the state of the account that the entry itself is of."""
        ended = STEPS in entry and NODE not in entry[STEPS]
        if ended or any(entry.get(key) is True for key in (UNPAIR_CONFIRMED, WIPE_CONFIRMED)):
            return TAKEN_BACK
        return SENT if entry.get(UNCONFIRMED) is True else CONFIRMED

    @staticmethod
    def unchecked(entry: Entry) -> bool:
        """Tells whether an older release saved the pairing and its node has not been checked since.

        That release saved a pairing before the node had answered through the key, and nothing once
        it had. Its record has no `membership` and no `old_way` false; this release writes those.
        """
        new = MEMBERSHIP in entry or entry.get(OLD_WAY) is False
        return not new and entry.get(CHECKED) is not True

    @staticmethod
    def another_machine(said: object, node_id: str) -> bool:
        """Tells whether an `info` answer proves that another machine than `node_id` gave it.

        Only an id as a node writes it is proof (`NodeIdentity`); anything else says nothing.
        """
        if not isinstance(said, str) or said == node_id:
            return False
        try:
            return str(uuid.UUID(said)) == said
        except ValueError:
            return False

    @classmethod
    def same_way(cls, one: Entry | None, other: Entry | None) -> bool:
        """Tells whether two records of one pairing name the same account and the same way to it.

        The name and an address that is not fixed are looked up afresh, so they do not count.
        """
        if one is None or other is None or not cls.same_pairing(one, other):
            return False
        return cls._way(one) == cls._way(other)

    @staticmethod
    def _way(entry: Entry) -> tuple[Any, ...]:
        fixed = entry.get("address") if entry.get("address_fixed") else None
        port = entry.get("ssh_port") or DEFAULT_SSH_PORT
        return entry.get("user") or "", port, fixed, entry.get("overlay_name") or None

    @classmethod
    def state(cls, entry: Entry, user: str) -> str | None:
        """Returns the state of one account; None when it is not listed."""
        if user in cls.others(entry):
            return SENT
        return cls.own_state(entry) if entry.get("user") == user else None

    @classmethod
    def may_have(cls, entry: Entry) -> dict[str, str]:
        """Returns each account that may have the key, with its attempt; the entry stays for them."""
        accounts = cls.others(entry)
        if entry.get("user") and cls.own_state(entry) != TAKEN_BACK:
            accounts.setdefault(str(entry["user"]), str(entry.get(MEMBERSHIP) or ""))
        return accounts

    @classmethod
    def sent(cls, entry: Entry, attempt: Entry) -> Entry:
        """The key is about to be sent to the attempt's account."""
        user = str(attempt.get("user") or "")
        if not user or cls.state(entry, user) in (SENT, CONFIRMED):
            return entry
        if entry.get("user") == user and STEPS not in entry:
            return cls._without(entry, UNPAIR_CONFIRMED, WIPE_CONFIRMED)
        noted = {**cls.others(entry), user: str(attempt.get(MEMBERSHIP) or "")}
        steps = entry.get(STEPS, [NODE])
        if NODE not in steps and PIN not in steps:  # it needs the host key again
            entry = {**entry, STEPS: [*steps, PIN]}
        return cls._with_others(entry, noted)

    @classmethod
    def not_taken(cls, entry: Entry, attempt: Entry, before: Entry | None) -> Entry:
        """The attempt certainly left no key; one that an earlier attempt left may still be there.

        Args:
            entry: The entry.
            attempt: The attempt.
            before: The record from before the attempt.
        """
        user, others = str(attempt.get("user") or ""), cls.others(entry)
        if user in others:
            if others[user] == str(attempt.get(MEMBERSHIP) or ""):
                del others[user]
            return cls._with_others(entry, others)
        if entry.get("user") != user or STEPS in entry:
            return entry
        if cls.same_pairing(entry, attempt):
            return {**entry, UNPAIR_CONFIRMED: True}
        if before is None or not cls.same_pairing(entry, before):
            return entry
        ended = (UNPAIR_CONFIRMED, WIPE_CONFIRMED)
        return {**entry, **{key: before[key] for key in ended if key in before}}

    @classmethod
    def taken_back(cls, entry: Entry, attempt: Entry) -> Entry:
        """The node said that the attempt's account does not have the key any more."""
        user, others = str(attempt.get("user") or ""), cls.others(entry)
        if user in others:
            del others[user]
            return cls._with_others(entry, others)
        # Another wipe token came with the key of a later attempt. A removal strikes out its step.
        same = cls.same_pairing(entry, attempt) and entry.get(TOKEN) == attempt.get(TOKEN)
        if str(entry.get("user") or "") == user and STEPS not in entry and same:
            return {**entry, UNPAIR_CONFIRMED: True}
        return entry

    @classmethod
    def given_up(cls, entry: Entry) -> Entry:
        """A person has the other accounts not asked any more."""
        return cls._with_others(entry, {})

    @classmethod
    def _with_others(cls, entry: Entry, others: dict[str, str]) -> Entry:
        kept = cls._without(entry, OTHER_ACCOUNTS)
        return {**kept, OTHER_ACCOUNTS: others} if others else kept

    @staticmethod
    def _without(entry: Entry, *keys: str) -> Entry:
        return {key: value for key, value in entry.items() if key not in keys}
