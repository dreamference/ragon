"""What a machine that Ragon set up before becomes at an update (specs/DREAMFERENCE_FRONTDOOR.md §2.11).

Machines are updated one by one and in any order, so each decides from what it holds itself: the
one with the accounts is the primary, one that follows a primary keeps working as before, and a
machine with neither is a primary with no nodes, as it was. The network is asked one thing only:
whether another machine has the accounts, which must then keep the cluster's name for itself.

`ragon-admin node upgrade` decides, before the installer opens the door. With `--notice` it says
what changed, after it, and whether the running model server lost its memory guard. Both may run
again and change nothing then.
"""

import socket
import sqlite3
import sys
from typing import Final, TextIO

from dreamference.node.accounts_unread_error import AccountsUnreadError
from dreamference.node.node_settings import NodeSettings

# What `decide` returns on a machine that opens no door.
NO_DOOR: Final[int] = 4
# `install.sh` reads this one too: nothing was decided and nothing was changed.
UNDECIDED: Final[int] = 5
ACCOUNTS_WAIT_S: Final[float] = 10.0  # how long another program may hold the accounts meanwhile
# Kept in the node's settings from the update until the person was told the new address.
NOTICE_OWED: Final[str] = "door_notice"
PEOPLE: Final[str] = "SELECT 1 FROM users WHERE service = 0 AND removed IS NULL LIMIT 1"

MOVED: Final[str] = (
    "📢 This machine is a Ragon primary now. It has one new address for the web page, sign-in and "
    "the models: https://{host} (for other tools: https://{host}/v1).\n"
    "   The old addresses still answer, the models on port {port}.\n"
)
NOT_OPEN: Final[str] = (
    "📢 This machine is a Ragon primary now, but its new address https://{host} is not open yet: "
    "{problem}\n"
    "   Until `ragon-admin node door --install` has opened it, everything works at the old "
    "addresses, as before.\n"
)
WAITING: Final[str] = (
    "👉 These machines of the cluster still work as before: {names}. Take each one in with "
    "`ragon-admin node upgrade <name>`; from then on it accepts only this primary.\n"
)
FOLLOWS: Final[str] = (
    "📢 This machine follows the primary {primary} and works as before. To make it a node of that "
    "cluster, run on the primary: {command}\n"
    "   From then on its model port serves only this machine and the primary, and its web search only "
    "this machine.\n"
)
NOT_ALONE: Final[str] = (
    "📢 {primary} has the accounts on this network, so this machine opened no address of its own. "
    "It works as before.\n"
    "   To make it a node of that cluster, run `ragon-admin node primary {node}` here, then "
    "`ragon-admin node add {name}` on that machine.\n"
    "   To make it a primary of its own: `ragon-admin node door --install --name <name>`.\n"
)
UNREAD: Final[str] = (
    "❌ The accounts on this machine cannot be read: {error}\n"
    "   Whether this machine is the primary is not decided, and nothing was changed. Close the\n"
    "   program that uses {path}, then run `ragon-admin node upgrade` and\n"
    "   `ragon-admin node door --install`.\n"
)
STILL_OPEN: Final[str] = (
    "❌ Whether this machine is the primary is not decided yet, and nothing was changed. Run\n"
    "   `ragon-admin node upgrade`, then `ragon-admin node door --install`.\n"
)
UNREADABLE: Final[str] = (
    "⚠️  The settings of this node cannot be read: {path}. They stay as they are and no new address "
    "was opened, because they say whether this machine follows a primary. "
    "Repair the file, then run the installer again.\n"
)


class ClusterUpgrade:
    """Decides what an updated machine is, and tells the person."""

    @classmethod
    def run(cls, *, notice: bool = False, name: str | None = None) -> int:
        """Carries out `ragon-admin node upgrade`.

        Args:
            notice: Only say what changed.
            name: Take this node into the cluster instead (on the primary).

        Returns:
            int: 0; `NO_DOOR` when this machine is to open no door; `UNDECIDED` when its accounts
            cannot be read, and nothing was changed; 1 when `name` stays as it is.
        """
        if name is not None:
            from dreamference.node.old_way_nodes import OldWayNodes

            return OldWayNodes.pair(name)
        if not notice:
            try:
                return cls.decide()
            except AccountsUnreadError as error:
                return cls._undecided(error, sys.stderr)
        from dreamference.vllm_server.psi_guard_unit import PsiGuardUnit

        try:
            return cls.tell()
        except AccountsUnreadError as error:
            # `ragon update` shows only what this one writes to its standard output.
            return cls._undecided(error, sys.stdout)
        finally:
            PsiGuardUnit.tell()  # On every machine, whatever its role, and last.

    @classmethod
    def decide(cls) -> int:
        """Settles this machine's role; returns 0, or `NO_DOOR` when it is to open none.

        Raises:
            AccountsUnreadError: The accounts cannot be read; nothing was changed.
        """
        from dreamference.node.node_primary_only import NodePrimaryOnly

        if not NodeSettings.readable():
            sys.stderr.write(UNREADABLE.format(path=NodeSettings.path()))
            return NO_DOOR
        if cls._waits() or NodeSettings.pinned_primary():
            return NO_DOOR
        if NodePrimaryOnly.on() and not cls._left_open_with_people():
            return NO_DOOR
        if NodeSettings.primary_unchosen():
            if cls._has_people():
                cls._become_primary()
            elif cls._other_primary() is not None:
                return NO_DOOR
        if NodeSettings.auth_primary():
            from dreamference.node.old_way_nodes import OldWayNodes

            OldWayNodes.mark()
        from dreamference.node.cluster_door_setup import SOCKET_UNIT, ClusterDoorSetup

        if not (ClusterDoorSetup.unit_dir / SOCKET_UNIT).exists():
            NodeSettings.write_value(NOTICE_OWED, True)
        return 0

    @classmethod
    def tell(cls) -> int:
        """Says what this machine is now, and what is left to do; nothing when nothing is.

        Raises:
            AccountsUnreadError: The accounts cannot be read; nothing was changed.
        """
        from dreamference.node.node_primary_only import NodePrimaryOnly

        if cls._waits():
            return 0
        if (
            NodeSettings.pinned_primary() is None
            and NodePrimaryOnly.on()
            and cls._left_open_with_people()
        ):
            # `decide` would make it the primary, and did not yet: its ports stay as they are.
            sys.stdout.write(STILL_OPEN)
            return UNDECIDED
        # A node that an earlier build paired and left open closes here: its primary has the link.
        NodePrimaryOnly.apply()
        if NodeSettings.pinned_primary() or NodePrimaryOnly.on():
            cls._tell_node()
            return 0
        if NodeSettings.read_value(NOTICE_OWED) is True:
            cls._tell_address()
        elif NodeSettings.primary_unchosen() and not cls._has_people():
            cls._tell_not_alone()
        if NodeSettings.auth_primary():
            from dreamference.node.old_way_nodes import OldWayNodes

            if names := OldWayNodes.names():
                sys.stdout.write(WAITING.format(names=", ".join(names)))
        return 0

    # -- what it says ----------------------------------------------------------------------------

    @staticmethod
    def _undecided(error: AccountsUnreadError, output: TextIO) -> int:
        from dreamference.accounts.accounts_store import AccountsStore

        output.write(UNREAD.format(error=error, path=AccountsStore.default_path()))
        return UNDECIDED

    @staticmethod
    def _tell_address() -> None:
        from dreamference.node.cluster_door import CA_PATH
        from dreamference.node.cluster_door_setup import ClusterDoorSetup
        from dreamference.node.cluster_name import ClusterName
        from dreamference.node.node_advertiser import NodeAdvertiser

        # The door's own route: the model server may still be loading.
        problem = ClusterDoorSetup.problem(path=CA_PATH) or ClusterDoorSetup.name_problem()
        if problem is not None:
            sys.stdout.write(NOT_OPEN.format(host=ClusterName.host(), problem=problem))
            return
        port = NodeAdvertiser.model_port()
        sys.stdout.write(MOVED.format(host=ClusterName.host(), port=port))
        NodeSettings.write_value(NOTICE_OWED, None)

    @classmethod
    def _tell_node(cls) -> None:
        from dreamference.node.node_admin_hop import NodeAdminHop
        from dreamference.node.node_primary_only import NodePrimaryOnly

        if NodePrimaryOnly.on():
            return
        # Without the primary's key here, that primary has no pairing with this machine.
        step = "upgrade" if NodeAdminHop.primary_key_path().is_file() else "add"
        sys.stdout.write(
            FOLLOWS.format(
                primary=NodeSettings.primary_name(),
                command=f"ragon-admin node {step} {cls._own_name()}",
            )
        )

    @classmethod
    def _tell_not_alone(cls) -> None:
        from dreamference.node.cluster_door_setup import SOCKET_UNIT, ClusterDoorSetup
        from dreamference.node.node_browser import NodeBrowser

        if (ClusterDoorSetup.unit_dir / SOCKET_UNIT).exists():
            return
        if (other := cls._other_primary()) is not None:
            title, node = NodeBrowser.title(other), other["node"]
            sys.stdout.write(NOT_ALONE.format(primary=title, node=node, name=cls._own_name()))

    # -- what it finds ---------------------------------------------------------------------------

    @staticmethod
    def _own_name() -> str:
        return socket.gethostname().split(".", 1)[0]

    @staticmethod
    def _waits() -> bool:
        """Whether this machine waits for its primary (R4): an update leaves it waiting."""
        return NodeSettings.primary_unchosen() and NodeSettings.read_value("unpaired") is True

    @classmethod
    def _left_open_with_people(cls) -> bool:
        """Whether an earlier build paired this machine, left it open, and it has its own people.

        Such a machine is still the primary of those people.
        """
        from dreamference.node.cluster_tls import PAIRED_FILE, ClusterTls
        from dreamference.node.node_primary_only import CLOSED

        return (
            NodeSettings.read_value(CLOSED) is not True
            and not (ClusterTls.directory() / PAIRED_FILE).is_file()
            and cls._has_people()
        )

    @staticmethod
    def _has_people() -> bool:
        """Whether somebody has an account here; the model server's own accounts do not count.

        Raises:
            AccountsUnreadError: Another program holds the accounts, or they are damaged.
        """
        from dreamference.accounts.accounts_store import AccountsStore

        store = AccountsStore.default_path()
        if not store.exists():
            return False
        try:
            with AccountsStore.reading(store, ACCOUNTS_WAIT_S) as db:
                return db.execute(PEOPLE).fetchone() is not None
        except sqlite3.Error as error:
            raise AccountsUnreadError(str(error)) from error

    @staticmethod
    def _become_primary() -> None:
        from dreamference.accounts.accounts_error import AccountsError
        from dreamference.accounts.accounts_migrate import AccountsMigrate
        from dreamference.accounts.accounts_store import AccountsStore
        from dreamference.node.node_identity import NodeIdentity

        try:
            store = AccountsStore()
        # Taken since they were read, or an older service that does not end.
        except (AccountsError, sqlite3.Error) as error:
            raise AccountsUnreadError(str(error)) from error
        AccountsMigrate.migrate(store, NodeIdentity.ensure(), [])

    @staticmethod
    def _other_primary() -> dict[str, str] | None:
        """Returns the advert of another machine that has the accounts, if there is one."""
        from dreamference.accounts.accounts_migrate import AccountsMigrate
        from dreamference.node.node_browser import NodeBrowser
        from dreamference.node.node_identity import NodeIdentity

        own = NodeIdentity.read()
        others = AccountsMigrate.advertised_primaries(NodeBrowser.browse)
        return next((entry for entry in others if entry.get("node") not in (None, own)), None)
