"""What paired nodes know the primary by, in its backup (FRONTDOOR R38, A47).

A node accepts a primary by its id, its SSH key and its signing keys, not by the machine. With
these files a restored primary is the one the nodes were paired with; without them each node would
have to be paired again.
"""

import base64
import binascii
import json
import re
import shutil
from collections.abc import Callable, Collection, Sequence
from pathlib import Path
from typing import Final

from dreamference.admin.backup_error import BackupError
from dreamference.node.node_settings import NodeSettings

CONFIG: Final[str] = ".config/dreamference"
ACCOUNTS: Final[str] = ".local/share/dreamference/accounts"
NODES: Final[str] = f"{CONFIG}/nodes"
NODE_ID: Final[str] = f"{CONFIG}/node-id"
# Files that belong together: the first one tells whether the others are of any use.
SIGNING: Final[tuple[str, ...]] = (
    f"{ACCOUNTS}/signing-key.pem",
    f"{ACCOUNTS}/signing-key-next.pem",
    f"{ACCOUNTS}/signing-key-retiring.pem",
    f"{ACCOUNTS}/signing-keys.json",
)
GROUPS: Final[tuple[tuple[str, ...], ...]] = (
    (NODE_ID,),
    (f"{CONFIG}/node-advertise.json",),
    (f"{CONFIG}/service-key",),
    (".ssh/ragon-node_ed25519", ".ssh/ragon-node_ed25519.pub"),
    SIGNING,
    (f"{ACCOUNTS}/admin-envelope-key.pem",),
    (f"{ACCOUNTS}/admin-ticket", f"{ACCOUNTS}/admin-ticket.pub"),
)
FILES: Final[tuple[str, ...]] = tuple(name for group in GROUPS for name in group)
NODE_FILE: Final[re.Pattern[str]] = re.compile(
    re.escape(NODES) + r"/(?:known_hosts|[A-Za-z0-9][A-Za-z0-9-]{0,63}\.json)"
)


class BackupIdentity:
    """Reads and writes the primary's identity under one home folder."""

    def __init__(self, home: Path, write: Callable[[Path, bytes], None]) -> None:
        """Binds a home folder.

        Args:
            home: The home the files are in.
            write: Writes one file whole, with mode 0600.
        """
        self.home = home
        self.write = write

    def collect(self) -> bytes:
        """Returns the identity's files that exist, by their path under the home folder."""
        nodes = self.home / NODES
        names = [*FILES, *(f"{NODES}/{found.name}" for found in sorted(nodes.glob("*")))]
        found = {}
        for name in names:
            path = self.home / name
            if self._known(name) and path.is_file() and not path.is_symlink():
                found[name] = base64.b64encode(path.read_bytes()).decode("ascii")
        return json.dumps(found, sort_keys=True).encode("ascii")

    @staticmethod
    def _known(name: str) -> bool:
        return name in FILES or NODE_FILE.fullmatch(name) is not None

    @classmethod
    def read(cls, data: bytes) -> dict[str, bytes]:
        """Returns the files of a backup; refuses any path but those `collect` takes."""
        try:
            found = {
                str(name): base64.b64decode(value, validate=True)
                for name, value in json.loads(data).items()
            }
        except (ValueError, TypeError, AttributeError, binascii.Error) as error:
            raise BackupError("This is not a backup file.") from error
        if NODE_ID not in found or not all(cls._known(name) for name in found):
            raise BackupError("This is not a backup file.")
        return found

    def foreign(self, found: dict[str, bytes]) -> str:
        """Why this machine must not become the backed-up primary; empty when it may.

        It may when it is that primary, or has no part in any cluster yet.
        """
        if self.is_same(found):
            return ""
        if NodeSettings.pinned_primary():
            return "this machine follows another primary"
        if any((self.home / NODES).glob("*.json")):
            return "this machine has paired nodes of its own"
        return ""

    def is_same(self, found: dict[str, bytes]) -> bool:
        """Tells whether this machine is the backed-up primary itself."""
        try:
            return (self.home / NODE_ID).read_bytes().strip() == found[NODE_ID].strip()
        except OSError:
            return False

    def plan(self, found: dict[str, bytes], pending: Collection[str]) -> list[str]:
        """Names the files a restore writes; the caller keeps them until all are written.

        Another machine becomes the backed-up primary, so all of them. On that primary itself only
        what is missing: a key made since the backup, or a node paired or removed since, stays as
        it is. What a stopped restore had still to write is missing too, although the others of
        its group are here.

        Args:
            found: The files from `read`.
            pending: The names an earlier restore was to write and did not finish.
        """
        nodes = tuple(sorted(name for name in found if name not in FILES))
        names: list[str] = []
        for group in filter(None, (*GROUPS, nodes)):
            if not self.is_same(found):
                names += group
            elif self._is_here(group):
                names += [name for name in self._missing(group) if name in pending]
            elif group == SIGNING and any((self.home / name).exists() for name in SIGNING):
                # A next key that is staged stays so, and a key retired since does not come back.
                names += SIGNING[:1]
            else:
                names += group
        return names

    def restore(self, found: dict[str, bytes], aside: Path, names: Sequence[str]) -> bool:
        """Writes the files; one that is there is never overwritten and never deleted.

        A file in the way of one of `names` is moved to `aside` first. The node id is the first
        file written after that, so a machine that has it has nothing of its own left in the way.

        Args:
            found: The files from `read`.
            aside: A folder that does not exist yet.
            names: The files to write, from `plan`.

        Returns:
            bool: Whether anything was moved to `aside`.
        """
        there = [name for name in names if (self.home / name).exists()]
        if not self.is_same(found):
            there += [f"{NODES}/{path.name}" for path in (self.home / NODES).glob("known_hosts")]
        for name in dict.fromkeys(there):
            target = aside / name
            target.parent.mkdir(parents=True, exist_ok=True, mode=0o700)
            shutil.move(self.home / name, target)
        for name in names:
            if name in found:
                self.write(self.home / name, found[name])
        return bool(there)

    def _missing(self, group: tuple[str, ...]) -> tuple[str, ...]:
        """The files of a group that are not here; keys that have a timetable are complete."""
        if group == SIGNING and (self.home / SIGNING[-1]).exists():
            group = SIGNING[:1]
        return tuple(name for name in group if not (self.home / name).exists())

    def _is_here(self, group: tuple[str, ...]) -> bool:
        """A group goes by its first file, the nodes' records by their folder."""
        first = self.home / group[0]
        return first.parent.is_dir() if group[0] not in FILES else first.exists()


__all__ = ["BackupIdentity"]
