"""`ragon-admin node become-primary`, `join` and `archive` (FRONTDOOR R4 to R6).

`become-primary` is the one command for a node whose primary is gone: it makes a fresh primary with
no accounts and no nodes, under the cluster's old name. Accounts are created and nodes are paired
again. It is not `ragon-admin node primary --self`, which changes the role and nothing else.
"""

import argparse
import contextlib
import sys
from pathlib import Path
from typing import Final

from dreamference.node.cluster_archive import ClusterArchive
from dreamference.node.cluster_archive_error import ClusterArchiveError
from dreamference.node.cluster_export import ClusterExport
from dreamference.node.cluster_name import DOMAIN, LABEL, ClusterName
from dreamference.node.node_settings import NodeSettings

BECOME_PRIMARY: Final[str] = "become-primary"
JOIN: Final[str] = "join"
ARCHIVE: Final[str] = "archive"
COMMANDS: Final[tuple[str, ...]] = (BECOME_PRIMARY, JOIN, ARCHIVE)
LIST: Final[str] = "list"
EXPORT: Final[str] = "export"
LINUX: Final[str] = "linux"
UNFINISHED: Final[str] = ".becoming-primary"


class ClusterRole:
    """Parser and dispatch of the commands that change what a machine is in a cluster."""

    @classmethod
    def add_parser(
        cls, node_subparsers: "argparse._SubParsersAction[argparse.ArgumentParser]"
    ) -> None:
        """Adds the commands under `ragon-admin node`.

        Args:
            node_subparsers: The `node` parser's sub-parsers.
        """
        become = node_subparsers.add_parser(
            BECOME_PRIMARY,
            help="Turn a node whose primary is gone into a fresh primary with no accounts or nodes",
        )
        become.add_argument(
            "--name", help="The cluster's name (default: the name this node's cluster had)"
        )
        become.add_argument(
            "--yes", action="store_true", help="Do not ask; needed without a terminal"
        )
        join = node_subparsers.add_parser(
            JOIN,
            help="Make this machine a node of another cluster; its own accounts are archived",
        )
        join.add_argument(
            "address", nargs="?", help="The primary's name or address (default: choose from a list)"
        )
        join.add_argument(
            "--yes", action="store_true", help="Archive this machine's accounts without asking"
        )
        archive = node_subparsers.add_parser(
            ARCHIVE, help="List or export the accounts and folders this machine archived"
        )
        sub = archive.add_subparsers(dest="archive_command", required=True)
        sub.add_parser(LIST, help="Show every archive on this machine")
        export = sub.add_parser(EXPORT, help="Write an archive's users and folders into one file")
        export.add_argument("archive_id", nargs="?", help="The archive (default: the only one)")
        export.add_argument(
            "--out", type=Path, help="The file (default: ragon-archive-<id>.tar.gz here)"
        )
        export.add_argument(
            "--without-homes",
            action="store_true",
            help="Leave out the home folders of further accounts, which only root can read",
        )

    @staticmethod
    def _say(text: str) -> None:
        sys.stdout.write(text + "\n")

    @classmethod
    def run(cls, args: argparse.Namespace) -> int:
        """Runs one of `COMMANDS`; returns its exit code."""
        try:
            if args.node_command == JOIN:
                from dreamference.node.cluster_join import ClusterJoin

                return ClusterJoin.join(args.address, yes=args.yes)
            if args.node_command == BECOME_PRIMARY:
                return cls.become_primary(args.name, yes=args.yes)
            return cls._archive(args)
        except (ClusterArchiveError, OSError) as error:
            cls._say(f"❌ {error}")
            return 1

    # -- become-primary --------------------------------------------------------------------------

    @classmethod
    def become_primary(cls, name: str | None = None, *, yes: bool = False) -> int:
        """Makes this machine a primary: a fresh, empty one when it was a node.

        Args:
            name: The cluster's name; the one this node's cluster had unless given.
            yes: Never wait for input.

        Returns:
            int: 0 when it is one and its door is open, 1 when a step is left, which is named.

        Raises:
            ClusterArchiveError: When what is here from before could not be archived.
            OSError: When a file of this machine could not be read or written.
        """
        with ClusterArchive.lock():
            if ClusterArchive.recover():
                cls._say("An earlier join did not end; its accounts are back in place.")
            followed = NodeSettings.pinned_primary()
            fresh = bool(followed) or NodeSettings.read_value("unpaired") is True
            label = (name or "").strip().lower() or (
                (ClusterName.remembered() if fresh else None) or ClusterName.label()
            )
            if not LABEL.fullmatch(label):
                cls._say(
                    f"❌ {name} cannot be a cluster's name: use letters, digits and hyphens, at"
                    " most 63."
                )
                return 1
            if NodeSettings.auth_primary() and not followed:
                if cls._unfinished().exists():
                    cls._complete()
                    cls._say("An earlier become-primary did not end; the rest of it is done now.")
                else:
                    cls._say("This machine is already a primary.")
                return cls._open_door(label if name else None, yes=yes)
            if not cls._name_is_free(label):
                return 1
            if fresh and not name and ClusterName.remembered() is None:
                cls._say(
                    f"⚠️  The name of the old cluster is not known here; this one becomes {label}."
                    " Another: --name <name>"
                )
            if fresh and not yes and not cls._agreed(label):
                return 1
            cls._change(label, fresh=fresh)
        cls._say(f"✅ This machine is the primary of {label}{DOMAIN}.")
        code = cls._open_door(None, yes=yes)
        if fresh:
            cls._say(
                "Create the accounts again: ragon-admin node user add <name> (the first is the"
                " admin).\nPair the other nodes again: on each of them, ragon-admin node join."
            )
        return code

    @classmethod
    def _name_is_free(cls, label: str) -> bool:
        """Refuses the name while another machine answers to it: the old primary still runs."""
        try:
            holder = ClusterName.holder(label)
        except OSError as error:
            # The door looks again before it takes the name, and never takes one that is in use.
            cls._say(f"⚠️  Could not check whether {label}{DOMAIN} is in use: {error}")
            return True
        if holder is None:
            return True
        cls._say(
            f"❌ {label}{DOMAIN} is in use by {holder}, so its primary is not gone. To leave that"
            " cluster, remove this node on its primary. To start another cluster, choose a name:"
            f" ragon-admin node {BECOME_PRIMARY} --name <name>"
        )
        return False

    @classmethod
    def _agreed(cls, label: str) -> bool:
        from dreamference.node.cluster_join import ClusterJoin

        if not sys.stdin.isatty():
            cls._say("❌ This leaves the old cluster for good. Run it in a terminal, or add --yes.")
            return False
        question = (
            f"This machine becomes a new, empty primary of {label}{DOMAIN}. It stops following its"
            " old primary. Accounts are created again and nodes are paired again. If the old"
            " primary has a backup, restore that instead."
        )
        if ClusterJoin.agreed(question):
            return True
        cls._say("Nothing was changed.")
        return False

    @staticmethod
    def _unfinished() -> Path:
        """Returns the file that is there from before the change of the role until all is done."""
        return ClusterArchive.folder() / UNFINISHED

    @classmethod
    def _change(cls, label: str, *, fresh: bool) -> None:
        """Changes the role. A node's leftovers of an earlier role are archived, not reused."""
        from dreamference.accounts.accounts_migrate import AccountsMigrate
        from dreamference.node.node_certificate_receiver import NodeCertificateReceiver
        from dreamference.node.node_identity import NodeIdentity
        from dreamference.node.node_serve import NodeServe

        NodeIdentity.ensure()
        cls._unfinished().touch()

        def take_role() -> None:
            ClusterName.set(label)
            AccountsMigrate.choose_primary(None)

        if fresh:
            with ClusterArchive.aside(BECOME_PRIMARY) as kept:
                # Before the role: a primary takes orders from no other machine.
                NodeServe.revoke_all()
                NodeCertificateReceiver.remove()
                take_role()
            if kept is not None:
                cls._say(f"What an earlier role left here is archived in {kept}.")
        else:
            take_role()
        cls._complete()

    @classmethod
    def _complete(cls) -> None:
        """Does what a new primary needs after its role; each step may be done twice."""
        from dreamference.accounts.accounts_migrate import AccountsMigrate
        from dreamference.accounts.accounts_store import AccountsStore
        from dreamference.node.node_identity import NodeIdentity

        ClusterName.remember(None)
        AccountsMigrate.advertise()
        store = AccountsStore()
        with contextlib.closing(store.db):
            AccountsMigrate.provision_service_key(NodeIdentity.ensure(), store)
        AccountsMigrate.follow_role()
        cls._unfinished().unlink()

    @classmethod
    def _open_door(cls, name: str | None, *, yes: bool) -> int:
        """Opens the cluster's door where it is not open yet; a new name needs it restarted."""
        if not sys.platform.startswith(LINUX):
            cls._say("It works alone: in this release a primary with nodes needs Linux.")
            return 0
        import getpass

        from dreamference.node.cluster_door_setup import ClusterDoorSetup

        ready = ClusterDoorSetup.installed(getpass.getuser())
        if name is None and ready and not ClusterDoorSetup.helper_outdated():
            return 0
        if ClusterDoorSetup.install(yes=yes, name=name) == 0:
            return 0
        cls._say("The door is not open yet. To finish: ragon-admin node door --install")
        return 1

    # -- archive ---------------------------------------------------------------------------------

    @classmethod
    def _archive(cls, args: argparse.Namespace) -> int:
        if args.archive_command == LIST:
            lines = [ClusterArchive.describe(folder) for folder in ClusterArchive.archives()]
            cls._say("\n".join(lines) or "No archive on this machine.")
            return 0
        with ClusterArchive.lock():
            if ClusterArchive.recover():
                cls._say("An earlier join did not end; its accounts are back in place.")
            folder = ClusterArchive.find(args.archive_id)
            out = args.out or Path(f"ragon-archive-{folder.name}.tar.gz")
            export = ClusterExport(folder, homes=not args.without_homes)
            people = export.write(out)
        cls._say(
            f"✅ {people} user(s) and their folders are in {out}. It holds password hashes: keep it"
            " private.\nOn a primary, `ragon-admin node user import users.json` adds them from it."
        )
        if args.without_homes and (left := export.homes()):
            cls._say(f"⚠️  Not in it, as you asked: the homes of {', '.join(left.values())}.")
        return 0
