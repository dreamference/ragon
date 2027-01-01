"""`ragon-admin node join`: a machine, also a primary, becomes a node of another cluster (R5).

The request is the one `ragon-admin node request` sends. What is different: a primary may ask too,
and the command is itself the consent, so this machine needs no switch for it. Until the other
primary's admin has approved, nothing changes here. Then the accounts and the users' folders are put
aside (`cluster_archive.py`) for the last step of the pairing, and put back when that step fails.
"""

import sys
from pathlib import Path
from typing import ClassVar, Final

from dreamference.node.cluster_archive import (
    ACCOUNTS,
    SERVICE_KEY,
    ClusterArchive,
)
from dreamference.node.cluster_archive_error import ClusterArchiveError
from dreamference.node.node_identity import NodeIdentity
from dreamference.node.node_pairing import NodePairing
from dreamference.node.node_settings import NodeSettings
from dreamference.node.primary_link import Wire
from dreamference.node.secondary_pairing import REFUSED, SecondaryPairing
from dreamference.node.secondary_pairing_record import SecondaryPairingRecord

HOMES_STAY: Final[str] = (
    "Your own sessions and projects stay where they are, and so do the homes of further accounts"
    " (/var/lib/ragon-accounts); an export of the archive has a copy of those homes."
)
NO_TERMINAL: Final[str] = (
    "Open a terminal to join a cluster: its admin compares the code shown here."
)


class ClusterJoin(SecondaryPairing):
    """Asks a primary for membership and archives what this machine kept as a primary itself."""

    command: ClassVar[str] = "ragon-admin node join"
    refused: ClassVar[str] = (
        REFUSED + " On it, node_pairing_v2 = false must not be under [features] in"
        " ~/.config/dreamference/config.toml."
    )

    @classmethod
    def join(cls, address: str | None = None, *, yes: bool = False) -> int:
        """Makes this machine a node of the primary the user names.

        Args:
            address: The primary's host name or address; asked for when None.
            yes: Do not ask whether to archive the accounts of this machine.

        Returns:
            int: 0 once this machine is a member, or when the user stopped at a question.
        """
        node_id = NodeIdentity.ensure()
        try:
            with ClusterArchive.lock():
                if ClusterArchive.recover():
                    cls._say(("An earlier join did not end; its accounts are back in place.", 0))
            record = SecondaryPairingRecord.read(node_id)
            if not cls._unavailable(node_id, record) and record is None and not yes:
                question = cls.question()
                if question and not cls.agreed(question):
                    return cls._say(("Nothing was changed.", 0))
        except (ClusterArchiveError, OSError) as error:
            return cls._say((f"❌ {error}", 1))
        return cls.run(address=address)

    @staticmethod
    def question() -> str:
        """Says what joining puts aside here; empty when there is nothing to put aside."""
        items = [name for name in ClusterArchive.present() if name != SERVICE_KEY]
        if not items:
            return ""
        people = (
            ClusterArchive.users_in(ClusterArchive.items()[ACCOUNTS]) if ACCOUNTS in items else []
        )
        names = ", ".join(user["username"] for user in people) or "none"
        return (
            "This machine becomes a node of the other cluster. Its own accounts"
            f" ({names}) and their folders are archived here and no longer used; nothing is"
            f" deleted.\n{HOMES_STAY}"
        )

    @staticmethod
    def agreed(question: str) -> bool:
        """Asks a yes-or-no question; anything but a yes is a no."""
        sys.stdout.write(question + "\n")
        try:
            return input("Go on? [y/N] ").strip().lower() in ("y", "yes")
        except (EOFError, KeyboardInterrupt):
            sys.stdout.write("\n")
            return False

    @classmethod
    def _unavailable(cls, node_id: str | None, record: SecondaryPairingRecord | None) -> str:
        pinned = NodeSettings.pinned_primary()
        if pinned and not (record is not None and record.primary_id == pinned):
            return (
                f"This machine is already a node of {NodeSettings.primary_name()}. Remove it on"
                f" that primary first (`ragon-admin node remove {node_id}`)."
            )
        nodes = [str(one.get("name") or one["node"]) for one in NodePairing.on_record()]
        if nodes:
            return (
                f"This machine is the primary of {', '.join(nodes)}. Remove"
                f" {'it' if len(nodes) == 1 else 'them'} first (`ragon-admin node remove <name>`):"
                " a node follows one primary."
            )
        if not sys.platform.startswith("linux"):
            return "Joining a cluster this way needs Linux in this release."
        if not sys.stdin.isatty() or not sys.stdout.isatty():
            return NO_TERMINAL
        return ""

    @classmethod
    def _finish(cls, call: Wire, record: SecondaryPairingRecord, *, quiet: bool = False) -> int:
        kept: Path | None = None
        try:
            if NodeSettings.pinned_primary() == record.primary_id:
                # A killed command had made it a member already: only the end is missing, and what
                # is here now belongs to the new cluster.
                with ClusterArchive.lock():
                    return super()._finish(call, record, quiet=quiet)
            with ClusterArchive.lock(), ClusterArchive.aside("join") as kept:
                code = super()._finish(call, record, quiet=quiet)
        except (ClusterArchiveError, OSError) as error:
            return cls._say((f"❌ {error}", 1))
        # A member whose last step failed, too: the next run archives nothing.
        if kept is not None and (code == 0 or NodeSettings.pinned_primary() == record.primary_id):
            cls._say(
                (
                    f"Its own accounts and their folders are archived in {kept}.\n"
                    f"To export them: ragon-admin node archive export {kept.name}",
                    0,
                )
            )
        return code
