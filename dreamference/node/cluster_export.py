"""One file with the people of an archive (`ragon-admin node archive export`, FRONTDOOR R5).

It has the users, their groups, their folders, and the homes of further accounts, which stay in
`/var/lib/ragon-accounts` and which only root can read. It is whole or it is not there: it is
written under another name beside its place first, and nothing the archive should hold is left out
without saying so.
"""

import io
import json
import os
import subprocess
import tarfile
import time
from pathlib import Path
from typing import IO, Any, Final, cast

from dreamference.node.cluster_archive import ACCOUNTS, USERS, ClusterArchive
from dreamference.node.cluster_archive_error import ClusterArchiveError

HOMES_FOLDER: Final[str] = "homes"
PARTIAL: Final[str] = ".{}.ragon-partial"
PRIVATE_MODE: Final[int] = 0o600
AS_ROOT: Final[tuple[str, ...]] = ("sudo",)


class ClusterExport:
    """Writes one archive into a new `.tar.gz` file. Hold `ClusterArchive.lock` around it."""

    def __init__(self, folder: Path, *, homes: bool = True) -> None:
        """Takes the archive's folder, and whether the homes of further accounts belong in it."""
        self.folder = folder
        self.with_homes = homes
        self.users: dict[str, Any] = {"users": []}

    def write(self, out: Path) -> int:
        """Writes the file. `ragon-admin node user import` reads its `users.json` on a primary.

        Args:
            out: The file to write, readable by this user only. An existing one is refused.

        Returns:
            int: The number of people exported.

        Raises:
            ClusterArchiveError: When something is missing from the archive or cannot be read, or
                the file cannot be written.
        """
        partial = out.with_name(PARTIAL.format(out.name))
        try:
            partial.unlink(missing_ok=True)  # What a killed export left.
            if os.path.lexists(out):
                raise ClusterArchiveError(f"{out} cannot be written: it exists")
            if missing := ClusterArchive.missing(self.folder):
                raise ClusterArchiveError(
                    f"nothing was exported: {', '.join(missing)} is not in {self.folder}"
                )
            self.users = ClusterArchive.exported(self.folder / ACCOUNTS)
            descriptor = os.open(partial, os.O_WRONLY | os.O_CREAT | os.O_EXCL, PRIVATE_MODE)
        except OSError as error:
            raise ClusterArchiveError(f"{out} cannot be written: {error.strerror}") from error
        try:
            with os.fdopen(descriptor, "wb") as raw:
                self._fill(raw)
            self._publish(partial, out)
        except (OSError, tarfile.TarError) as error:
            raise ClusterArchiveError(f"the export stopped: {error}") from error
        finally:
            partial.unlink(missing_ok=True)
        return len(self._people())

    def _fill(self, raw: IO[bytes]) -> None:
        with tarfile.open(fileobj=raw, mode="w:gz") as tar:
            self._add_archive(tar)
            if self.with_homes:
                self._add_homes(tar)
        raw.flush()
        os.fsync(raw.fileno())

    @staticmethod
    def _publish(partial: Path, out: Path) -> None:
        """Gives the whole file its name; a file that took the name meanwhile is not replaced."""
        try:
            os.link(partial, out)
        except FileExistsError:
            raise
        except OSError as error:  # A file system without hard links, such as a USB stick's.
            if os.path.lexists(out):
                raise FileExistsError(f"{out} exists") from error
            partial.rename(out)

    def _people(self) -> list[dict[str, Any]]:
        return [user for user in self.users["users"] if not user.get("service")]

    def homes(self) -> dict[str, str]:
        """Returns the people of the archive who have a home of their own here, by its folder."""
        from dreamference.accounts import accounts_home
        from dreamference.accounts.accounts_error import AccountsError

        found = {}
        for user in self._people():
            try:
                short = accounts_home.AccountsHome.short_id(user["user_id"])
            except AccountsError:  # Such an id never got a home.
                continue
            if os.path.lexists(Path(accounts_home.HOMES) / short):
                found[short] = str(user["username"])
        return found

    def _add_archive(self, tar: tarfile.TarFile) -> None:
        from dreamference.accounts.groups import GROUPS_FILE

        listing = json.dumps(self.users, indent=2).encode() + b"\n"
        entry = tarfile.TarInfo("users.json")
        entry.size, entry.mode, entry.mtime = len(listing), PRIVATE_MODE, int(time.time())
        tar.addfile(entry, io.BytesIO(listing))
        groups = self.folder / ACCOUNTS / GROUPS_FILE
        for path, name in ((groups, GROUPS_FILE), (self.folder / USERS, USERS)):
            if path.exists():
                tar.add(path, name)

    def _add_homes(self, tar: tarfile.TarFile) -> None:
        """Copies the homes in through root's `tar`: each belongs to a Unix user of its own.

        Raises:
            ClusterArchiveError: When they could not all be read.
        """
        from dreamference.accounts import accounts_home

        homes = self.homes()
        if not homes:
            return
        command = ["tar", "--create", "--file=-", f"--directory={accounts_home.HOMES}", "--"]
        if os.geteuid() != 0:
            command = [*AS_ROOT, *command]
        refused = (
            f"the homes of {', '.join(homes.values())} in {accounts_home.HOMES} could not be read,"
            " which needs root. Run it again in a terminal, or leave them out: --without-homes"
        )
        try:
            with subprocess.Popen([*command, *homes], stdout=subprocess.PIPE) as reader:
                self._copy(cast("IO[bytes]", reader.stdout), tar)
        except (OSError, tarfile.ReadError) as error:
            raise ClusterArchiveError(refused) from error
        if reader.returncode != 0:
            raise ClusterArchiveError(refused)

    @staticmethod
    def _copy(stream: IO[bytes], tar: tarfile.TarFile) -> None:
        with tarfile.open(fileobj=stream, mode="r|") as source:
            for member in source:
                content = source.extractfile(member) if member.isreg() else None
                member.name = f"{HOMES_FOLDER}/{member.name}"
                if member.islnk():
                    member.linkname = f"{HOMES_FOLDER}/{member.linkname}"
                member.pax_headers = {}  # They would win over the new names.
                tar.addfile(member, content)
