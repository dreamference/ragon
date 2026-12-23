"""What paired nodes know the primary by, in its backup (FRONTDOOR R38, A47).

A node accepts a primary by its id, its SSH key and its signing keys, not by the machine. With
these files a restored primary is the one the nodes were paired with; without them each node would
have to be paired again.
"""

import base64
import binascii
import json
import re
from collections.abc import Callable
from pathlib import Path
from typing import Final

from dreamference.admin.backup_error import BackupError
from dreamference.node.node_settings import NodeSettings

CONFIG: Final[str] = ".config/dreamference"
ACCOUNTS: Final[str] = ".local/share/dreamference/accounts"
NODES: Final[str] = f"{CONFIG}/nodes"
NODE_ID: Final[str] = f"{CONFIG}/node-id"
FILES: Final[tuple[str, ...]] = (
    NODE_ID,
    f"{CONFIG}/node-advertise.json",
    f"{CONFIG}/service-key",
    ".ssh/ragon-node_ed25519",
    ".ssh/ragon-node_ed25519.pub",
    f"{ACCOUNTS}/signing-key.pem",
    f"{ACCOUNTS}/signing-key-next.pem",
    f"{ACCOUNTS}/signing-key-retiring.pem",
    f"{ACCOUNTS}/signing-keys.json",
    f"{ACCOUNTS}/admin-envelope-key.pem",
    f"{ACCOUNTS}/admin-ticket",
    f"{ACCOUNTS}/admin-ticket.pub",
)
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
        try:
            own = (self.home / NODE_ID).read_bytes().strip()
        except OSError:
            own = b""
        if own and own == found[NODE_ID].strip():
            return ""
        if NodeSettings.pinned_primary():
            return "this machine follows another primary"
        if any((self.home / NODES).glob("*.json")):
            return "this machine has paired nodes of its own"
        return ""

    def restore(self, found: dict[str, bytes]) -> None:
        """Writes the files; a key that the backup does not have is not left beside them."""
        for name in FILES:
            if name not in found and name.startswith(ACCOUNTS):
                (self.home / name).unlink(missing_ok=True)
        for name, data in found.items():
            self.write(self.home / name, data)


__all__ = ["BackupIdentity"]
