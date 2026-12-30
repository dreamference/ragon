"""A machine that is to be a node and is not paired yet (specs/DREAMFERENCE_FRONTDOOR.md R4).

It only waits: it serves no model, accepts no client and says how to pair. `ragon-admin node wait`
makes a machine one. It ends when the machine follows a primary or becomes one. A machine nobody
said this of is a primary with no nodes, and serves as before.
"""

import sqlite3
import sys
from contextlib import closing
from typing import Final

from dreamference.node.node_settings import (
    NODE_PAIRING_V2,
    ROLE_PRIMARY,
    ROLE_SECONDARY,
    NodeSettings,
)

WAITS: Final[str] = (
    "This machine is a Ragon node that is not paired with a primary, so it serves no model and "
    "accepts no client."
)
ASK_HERE: Final[str] = (
    "To pair it, run `ragon-admin node request` on this machine and approve the request on the "
    "primary."
)
ADD_THERE: Final[str] = (
    "To pair it, run `ragon-admin node add <this machine's name or address>` on the primary."
)
OR_LEAD: Final[str] = "To make it a primary instead, run `ragon-admin node primary --self` here."

PEOPLE: Final[str] = "SELECT 1 FROM users WHERE service = 0 AND removed IS NULL LIMIT 1"


class UnpairedNode:
    """Makes this machine an unpaired node, and says what one does."""

    @classmethod
    def line(cls) -> str | None:
        """Says that this machine is not paired and how to pair it; None when it is no such node."""
        if not NodeSettings.unpaired():
            return None
        pair = ASK_HERE if NodeSettings.features()[NODE_PAIRING_V2] else ADD_THERE
        return f"{WAITS} {pair} {OR_LEAD}"

    @classmethod
    def refuse_start(cls) -> None:
        """Ends a start of the model server on a node that is not paired.

        Raises:
            SystemExit: This machine is one.
        """
        if line := cls.line():
            raise SystemExit(f"❌ {line} Nothing was started.")

    @classmethod
    def wait(cls) -> int:
        """`ragon-admin node wait`: from here on this machine waits for a primary.

        Refused on a primary, on a node that follows one, and where somebody has an account.

        Returns:
            int: The exit code.
        """
        if reason := cls._refusal():
            sys.stdout.write(f"❌ {reason} Nothing was changed.\n")
            return 1
        NodeSettings.set_unpaired()
        sys.stdout.write(f"{cls.line()}\n")
        return 0

    @staticmethod
    def _refusal() -> str | None:
        from dreamference.node.node_primary_only import NodePrimaryOnly

        role = NodeSettings.role()
        if role == ROLE_SECONDARY or NodePrimaryOnly.on():
            return "This machine is already a node of a primary."
        if role == ROLE_PRIMARY:
            return "This machine is a primary."
        if not NodeSettings.primary_unchosen():
            return f"{NodeSettings.path()} cannot be read."
        from dreamference.accounts.accounts_store import AccountsStore

        store = AccountsStore.default_path()
        # A start that ended before its first table leaves an empty file: nobody has an account there.
        if not store.exists() or store.stat().st_size == 0:
            return None
        try:
            with closing(sqlite3.connect(f"{store.as_uri()}?mode=ro", uri=True)) as db:
                used = db.execute(PEOPLE).fetchone()
        except sqlite3.Error as error:
            return f"The accounts on this machine cannot be read ({error})."
        return "People have accounts on this machine, so it is a primary." if used else None
