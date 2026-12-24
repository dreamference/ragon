"""What a machine kept as a primary, put aside when it becomes a node or starts afresh (FRONTDOOR R5).

Each archive is a folder of its own below `~/.local/share/dreamference/cluster-archives`, private to
its owner. The accounts and the users' folders are moved there whole, by renaming them: nothing in
them is read, changed or deleted. `cluster_export.py` writes one file with the users, their groups
and their folders; the signing keys stay in the archive.

A move that did not end in a membership is put back, also after the command was killed: the
manifest is written first and says `open` until then. A note beside the archives says that the
accounts service was stopped for the move, so that it starts again after a kill too. When the
machine restarts in the middle, the service itself settles the move before it opens the accounts,
and `AccountsStore` makes no new ones while a move is open.
"""

import contextlib
import json
import os
import re
import shutil
import tempfile
import time
from collections.abc import Iterator
from pathlib import Path
from typing import Any, Final

from dreamference.config.file_lock import FileLock
from dreamference.node.cluster_archive_error import ClusterArchiveError
from dreamference.node.cluster_name import ClusterName
from dreamference.node.cluster_role_before import ClusterRoleBefore
from dreamference.node.node_identity import NodeIdentity
from dreamference.node.node_settings import NodeSettings

FOLDER: Final[str] = ".local/share/dreamference/cluster-archives"
MANIFEST: Final[str] = "manifest.json"
ACCOUNTS: Final[str] = "accounts"
USERS: Final[str] = "users"
SERVICE_KEY: Final[str] = "service-key"
OPEN: Final[str] = "open"
KEPT: Final[str] = "kept"
STOPPED_NOTE: Final[str] = ".accounts-stopped"
STAGED: Final[str] = ".manifest-"
ARCHIVE_ID: Final[re.Pattern[str]] = re.compile(r"[0-9]{8}-[0-9]{6}(?:-[0-9]+)?")
PRIVATE_DIR_MODE: Final[int] = 0o700


class ClusterArchive:
    """Puts a primary's accounts and folders aside, puts them back, lists and exports them."""

    @staticmethod
    def folder() -> Path:
        """Returns the folder of all archives, resolved at call time."""
        return Path.home() / FOLDER

    @staticmethod
    def items() -> dict[str, Path]:
        """Returns what an archive takes, by the name it gets there."""
        from dreamference.accounts.accounts_store import AccountsStore
        from dreamference.node.service_key import ServiceKey

        accounts = AccountsStore.default_path().parent
        return {
            ACCOUNTS: accounts,
            USERS: accounts.parent / USERS,
            SERVICE_KEY: ServiceKey.path(),
        }

    @classmethod
    def present(cls) -> dict[str, Path]:
        """Returns the items this machine has now."""
        return {name: path for name, path in cls.items().items() if os.path.lexists(path)}

    @staticmethod
    def users_in(accounts: Path) -> list[dict[str, Any]]:
        """Returns the people with an account in an accounts folder; reads a copy.

        Raises:
            ClusterArchiveError: When the accounts cannot be read.
        """
        found = ClusterArchive.exported(accounts)["users"]
        return [user for user in found if not user.get("service")]

    @staticmethod
    def exported(accounts: Path) -> dict[str, Any]:
        """Returns the accounts as `ragon-admin node user export` prints them.

        A copy is opened, never the archived database: opening one may bring it up to date.

        Raises:
            ClusterArchiveError: When the accounts cannot be read.
        """
        import sqlite3

        from dreamference.accounts.accounts_store import AccountsStore

        if not (accounts / "accounts.db").is_file():
            return {"version": 1, "users": []}
        try:
            with tempfile.TemporaryDirectory(prefix="ragon-archive-") as work:
                for path in accounts.glob("accounts.db*"):  # with SQLite's own side files
                    shutil.copy2(path, work)
                store = AccountsStore(Path(work) / "accounts.db", audit_sink=lambda _: None)
                with contextlib.closing(store.db):
                    found: dict[str, Any] = json.loads(store.export_json())
        except (OSError, sqlite3.Error) as error:
            raise ClusterArchiveError(f"the accounts could not be read: {error}") from error
        return found

    # -- one archive -----------------------------------------------------------------------------

    @classmethod
    def _write_manifest(cls, folder: Path, manifest: dict[str, Any]) -> None:
        descriptor, staged = tempfile.mkstemp(dir=folder, prefix=STAGED)
        try:
            with os.fdopen(descriptor, "w", encoding="utf-8") as file:
                file.write(json.dumps(manifest, indent=2) + "\n")
                file.flush()
                os.fsync(file.fileno())
            Path(staged).replace(folder / MANIFEST)
        finally:
            Path(staged).unlink(missing_ok=True)

    @classmethod
    def manifest(cls, folder: Path) -> dict[str, Any]:
        """Reads an archive's manifest.

        Raises:
            ClusterArchiveError: When it is missing or damaged.
        """
        try:
            found = json.loads((folder / MANIFEST).read_text(encoding="utf-8"))
        except (OSError, ValueError) as error:
            raise ClusterArchiveError(f"{folder / MANIFEST} cannot be read: {error}") from error
        if not isinstance(found, dict) or not isinstance(found.get("items"), dict):
            raise ClusterArchiveError(f"{folder / MANIFEST} is damaged")
        return found

    @classmethod
    def archives(cls) -> list[Path]:
        """Returns the archives' folders, the oldest first."""
        folder = cls.folder()
        if not folder.is_dir():
            return []
        return sorted(path for path in folder.iterdir() if ARCHIVE_ID.fullmatch(path.name))

    @classmethod
    def _new_folder(cls) -> Path:
        parent = cls.folder()
        parent.mkdir(parents=True, exist_ok=True, mode=PRIVATE_DIR_MODE)
        parent.chmod(PRIVATE_DIR_MODE)
        stamp = time.strftime("%Y%m%d-%H%M%S", time.gmtime())
        count = 1
        while True:
            folder = parent / (stamp if count == 1 else f"{stamp}-{count}")
            try:
                folder.mkdir(mode=PRIVATE_DIR_MODE)
            except FileExistsError:
                count += 1
                continue
            return folder

    @staticmethod
    def _tidy(folder: Path) -> None:
        """Deletes the half-written manifest of a killed command."""
        for staged in folder.glob(f"{STAGED}*"):
            staged.unlink()

    @classmethod
    def _drop(cls, folder: Path) -> None:
        """Deletes an archive that holds nothing; one that still holds something stays."""
        cls._tidy(folder)
        (folder / MANIFEST).unlink(missing_ok=True)
        with contextlib.suppress(OSError):
            folder.rmdir()

    @classmethod
    def missing(cls, folder: Path) -> list[str]:
        """Returns the places of what the manifest names and the archive does not hold.

        Raises:
            ClusterArchiveError: When the manifest cannot be read.
        """
        items = cls.manifest(folder)["items"]
        return [path for name, path in items.items() if not os.path.lexists(folder / name)]

    @classmethod
    def _put_aside(cls, why: str, before: ClusterRoleBefore) -> Path | None:
        """Moves everything into a new, open archive; None when there is nothing to put back later.

        A primary without accounts gets one too: its role is what has to be put back.

        Raises:
            ClusterArchiveError: When something could not be moved. All of it is back in its place.
        """
        items = cls.present()
        if not items and not before.was_primary:
            return None
        for path in items.values():
            if path.is_symlink():
                raise ClusterArchiveError(f"{path} is a link; put the folder itself there first")
        folder = cls._new_folder()
        manifest = {
            "version": 1,
            "state": OPEN,
            "why": why,
            "created": int(time.time()),
            "node_id": NodeIdentity.read(),
            "cluster_name": ClusterName.label(),
            "was_primary": before.was_primary,
            "followed": before.followed,
            "items": {name: str(path) for name, path in items.items()},
        }
        try:
            cls._write_manifest(folder, manifest)
        except OSError as error:
            cls._drop(folder)
            raise ClusterArchiveError(f"nothing was archived: {error}") from error
        try:
            for name, path in items.items():
                path.rename(folder / name)
        except OSError as error:
            cls._put_back(folder)
            raise ClusterArchiveError(f"nothing was archived: {error}") from error
        return folder

    @classmethod
    def _put_back(cls, folder: Path) -> None:
        """Returns an open archive's items and role, and deletes the then empty archive.

        Raises:
            ClusterArchiveError: When an item's place is taken. It stays in the archive.
        """
        manifest = cls.manifest(folder)
        taken = []
        for name, path in manifest["items"].items():
            held, place = folder / name, Path(path)
            if not os.path.lexists(held):
                continue
            if os.path.lexists(place):
                taken.append(str(place))
                continue
            place.parent.mkdir(parents=True, exist_ok=True)
            held.rename(place)
        if taken:
            raise ClusterArchiveError(
                f"{', '.join(taken)} exists again, so what was there stays in {folder}"
            )
        if manifest.get("was_primary") is True and not NodeSettings.auth_primary():
            NodeSettings.set_self_primary()
        cls._drop(folder)

    @classmethod
    def _keep(cls, folder: Path) -> None:
        """Closes the archive of a machine that changed its role, with all of it moved in.

        Raises:
            ClusterArchiveError: When the manifest cannot be read.
        """
        manifest = cls.manifest(folder)
        for name, path in manifest["items"].items():
            # The role was changed by another command after a kill in the middle of the move.
            if not os.path.lexists(folder / name) and os.path.lexists(path):
                Path(path).rename(folder / name)
        if manifest["items"]:
            cls._tidy(folder)
            cls._write_manifest(folder, {**manifest, "state": KEPT})
        else:
            cls._drop(folder)

    @classmethod
    def _serve_again(cls) -> None:
        """Starts the accounts service that a move had stopped, in the role this machine has now.

        Not while an archive is open: the service would make new, empty accounts in its place.
        """
        from dreamference.accounts.accounts_migrate import AccountsMigrate
        from dreamference.accounts.accounts_service import AccountsService

        AccountsMigrate.follow_role()
        note = cls.folder() / STOPPED_NOTE
        if note.exists() and cls.open_archive() is None and AccountsService.resume():
            note.unlink()

    @classmethod
    @contextlib.contextmanager
    def lock(cls) -> Iterator[None]:
        """Lets one command at a time change what this machine is."""
        parent = cls.folder()
        parent.mkdir(parents=True, exist_ok=True, mode=PRIVATE_DIR_MODE)
        with (parent / ".lock").open("a+b") as handle:
            FileLock.lock(handle)
            yield

    @classmethod
    def recover(cls) -> bool:
        """Puts back what a stopped command had put aside, unless the machine did change its role.

        The accounts service starts again when that command had stopped it. Call it with `lock` held.

        Returns:
            bool: Whether something was put back.

        Raises:
            ClusterArchiveError: When it cannot be put back.
        """
        settled, back = cls._settle_open()
        if settled or (cls.folder() / STOPPED_NOTE).exists():
            cls._serve_again()
        return back

    @classmethod
    def before_service(cls) -> None:
        """Settles an interrupted move before the accounts service looks at the accounts.

        The service is enabled: after a reboot in the middle of a move it starts before anybody
        runs the command again.

        Raises:
            ClusterArchiveError: When a command moves the accounts now, or left them in a state
                that cannot be put back.
        """
        if not cls.folder().is_dir():
            return
        with (cls.folder() / ".lock").open("a+b") as handle:
            try:
                FileLock.lock(handle, wait=False)
            except BlockingIOError:
                if cls.open_archive() is not None:
                    raise ClusterArchiveError("this machine changes its cluster now") from None
                return
            cls._settle_open()
            (cls.folder() / STOPPED_NOTE).unlink(missing_ok=True)

    @classmethod
    def open_archive(cls) -> Path | None:
        """Returns the archive of a move that has not ended; None when there is none."""
        for folder in cls.archives():
            # Without a manifest nothing was moved into it yet.
            if (folder / MANIFEST).exists() and cls.manifest(folder).get("state") == OPEN:
                return folder
        return None

    @classmethod
    def _settle_open(cls) -> tuple[bool, bool]:
        """Closes the archives of stopped moves or puts them back: whether any was, and put back."""
        back = settled = False
        for folder in cls.archives():
            if not (folder / MANIFEST).exists():  # Stopped before anything was moved.
                cls._drop(folder)
                continue
            manifest = cls.manifest(folder)
            if manifest.get("state") != OPEN:
                continue
            settled = True
            if ClusterRoleBefore(
                manifest.get("followed"), manifest.get("was_primary") is True
            ).changed():
                cls._keep(folder)
                continue
            cls._put_back(folder)
            back = True
        return settled, back

    @classmethod
    @contextlib.contextmanager
    def aside(cls, why: str) -> Iterator[Path | None]:
        """Holds everything aside while the body changes the role, with the accounts service stopped.

        The body gets the archive, None when there was nothing to keep. The archive stays when the
        machine follows another primary at the end, or has become one. Otherwise everything goes
        back, whether the body ended or failed. Call it with `lock` held.

        Args:
            why: What the archive is made for (`join` or `become-primary`).

        Raises:
            ClusterArchiveError: When it cannot be moved or put back.
        """
        from dreamference.accounts.accounts_service import AccountsService

        before = ClusterRoleBefore(NodeSettings.pinned_primary(), NodeSettings.auth_primary())
        AccountsService.pause(cls.folder() / STOPPED_NOTE)
        try:
            folder = cls._put_aside(why, before)
            try:
                if before.was_primary:
                    NodeSettings.write_value("auth", None)
                yield folder if cls.held(folder) else None
            finally:
                cls._settle(folder, before)
        finally:
            cls._serve_again()

    @classmethod
    def held(cls, folder: Path | None) -> bool:
        """Whether there is an archive and something is in it."""
        return folder is not None and bool(cls.manifest(folder)["items"])

    @classmethod
    def _settle(cls, folder: Path | None, before: ClusterRoleBefore) -> None:
        """Keeps the archive of a machine that changed; puts the rest back, the role included."""
        if before.changed():
            if folder is not None:
                cls._keep(folder)
        elif folder is not None:
            cls._put_back(folder)

    # -- for the user ----------------------------------------------------------------------------

    @classmethod
    def find(cls, name: str | None) -> Path:
        """Returns one archive by its id; the only one when no id is given.

        Raises:
            ClusterArchiveError: When there is no such archive, or several to choose from.
        """
        found = cls.archives()
        if not found:
            raise ClusterArchiveError("this machine has no archive")
        if name is None and len(found) == 1:
            return found[0]
        for folder in found:
            if folder.name == name:
                return folder
        ids = ", ".join(folder.name for folder in found)
        raise ClusterArchiveError(f"name one of the archives: {ids}")

    @classmethod
    def describe(cls, folder: Path) -> str:
        """Returns one line about an archive."""
        try:
            manifest = cls.manifest(folder)
            if missing := cls.missing(folder):
                return f"{folder.name}\tnot complete: {', '.join(missing)} is not in {folder}"
            people = [user["username"] for user in cls.users_in(folder / ACCOUNTS)]
        except ClusterArchiveError as error:
            return f"{folder.name}\t{error}"
        named = f": {', '.join(people)}" if people else ""
        return (
            f"{folder.name}\tcluster {manifest.get('cluster_name')}\t"
            f"{len(people)} user(s){named}\t{folder}"
        )
