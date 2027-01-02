"""The change of an accounts store from release 0.9.12 to people by account ID in the groups file.

The groups file of 0.9.12 names people by username (`groups.py`). A program of that release would
go on reading it so, and its restore and purge would change accounts behind this release's back. At
the first open by this release the store therefore gets a fence: triggers that call a function only
this release registers on its connections. An older program, one that is running as well as one that
is started later, then fails at every change of who an account is, and at every new open; what it
serves without such a change goes on until it is restarted. A copy of the database carries the fence
with it.

Before the fence the two files are copied as they are, together, to `before-0.9.13`: with both put
back, and only then, release 0.9.12 works again. The next erasure of an account removes that copy.

The steps are in this order, and each open does what is missing: the pair, the fence (one
transaction), the groups file. A stop between two of them loses nothing and gives nobody a setting,
because the old file is read the same way before and after its conversion.
"""

import os
import shutil
import sqlite3
import tempfile
from contextlib import closing, suppress
from pathlib import Path
from typing import TYPE_CHECKING, Final

from dreamference.accounts.accounts_error import AccountsError
from dreamference.accounts.accounts_remote_io import exclusive
from dreamference.accounts.groups import GROUPS_FILE, AccountsGroups

if TYPE_CHECKING:
    from dreamference.accounts.accounts_store import AccountsStore

PAIR_DIR: Final[str] = "before-0.9.13"
# An older program shows this name in its error: "no such function: ...".
ADMISSION: Final[str] = "this_accounts_store_needs_ragon_0_9_13"
# `key_references`: release 0.9.12 inserts into it at every open of a store.
FENCED: Final[dict[str, str]] = {
    "needs_0_9_13_open": "INSERT ON key_references",
    "needs_0_9_13_create": "INSERT ON users",
    "needs_0_9_13_erase": "DELETE ON users",
    "needs_0_9_13_change": "UPDATE OF user_id, username, username_lower, removed ON users",
}


class AccountsCutover:
    """Admits this release's connections and takes an older store over."""

    @staticmethod
    def admit(db: sqlite3.Connection) -> None:
        """Lets a connection of this release change accounts; before its first statement."""
        # A build of SQLite can refuse every plain function in a trigger.
        db.execute("PRAGMA trusted_schema = ON")
        db.create_function(ADMISSION, 0, lambda: 1, deterministic=True)

    @classmethod
    def run(cls, store: "AccountsStore") -> None:
        """Brings the store and the groups file beside it to this release, if they are not."""
        groups = store.path.with_name(GROUPS_FILE)
        if not cls.fenced(store.db):
            with exclusive(groups):
                cls._fence(store, groups)
        # A damaged file, or one that cannot be written, stays: reading it fails closed.
        with suppress(OSError, AccountsError):
            AccountsGroups(groups).convert()

    @staticmethod
    def fenced(db: sqlite3.Connection) -> bool:
        """Whether an older program is kept out of this store."""
        marks = ", ".join("?" * len(FENCED))
        (found,) = db.execute(
            f"SELECT COUNT(*) FROM sqlite_master WHERE type = 'trigger' AND name IN ({marks})",
            tuple(FENCED),
        ).fetchone()
        return found == len(FENCED)

    @classmethod
    def _fence(cls, store: "AccountsStore", groups: Path) -> None:
        """Keeps the pair and sets the triggers while nobody else changes either file."""
        db = store.db
        with db:
            db.execute("BEGIN IMMEDIATE")
            if cls.fenced(db):
                return
            if db.execute("SELECT 1 FROM users LIMIT 1").fetchone():
                try:
                    cls._keep_pair(store.path, groups)
                except (OSError, sqlite3.Error) as error:
                    # Every setting stays in the converted file; only the way back is missing.
                    store.audit("accounts-copy", "-", PAIR_DIR, type(error).__name__)
            for name, change in FENCED.items():
                db.execute(
                    f"CREATE TRIGGER IF NOT EXISTS {name} BEFORE {change}"
                    f" BEGIN SELECT {ADMISSION}(); END"
                )

    @classmethod
    def _keep_pair(cls, path: Path, groups: Path) -> None:
        """Copies the database and the groups file as they are to `before-0.9.13`, both or none."""
        pair = path.with_name(PAIR_DIR)
        # A stop before the fence left an earlier copy; an older program may have gone on since.
        cls.drop_pair(path)
        work = Path(tempfile.mkdtemp(prefix=f".{PAIR_DIR}-", dir=path.parent))
        try:
            copy = work / path.name
            copy.touch(mode=0o600)
            with (
                closing(sqlite3.connect(f"{path.absolute().as_uri()}?mode=ro", uri=True)) as source,
                closing(sqlite3.connect(copy)) as target,
            ):
                source.backup(target)
            with suppress(FileNotFoundError):
                old = groups.read_bytes()
                with (work / groups.name).open("wb") as handle:
                    handle.write(old)
                    handle.flush()
                    os.fsync(handle.fileno())
                (work / groups.name).chmod(0o600)
            work.rename(pair)
            AccountsGroups.sync(pair)
        except BaseException:
            shutil.rmtree(work, ignore_errors=True)
            raise

    @classmethod
    def take_over(cls, staged: Path, target: Path) -> None:
        """Makes accounts from a backup or another node safe to put in place of `target`.

        They may come from release 0.9.12: the copy gets the fence before anything can open it at
        its place. The groups file that is there stays; it is about the people who were there. By
        account ID it says nothing about anyone else, so one that still goes by username is
        converted first, and nothing is installed beside one that cannot be.

        Args:
            staged: The checked copy, in a private folder.
            target: Where it is going to be installed.

        Raises:
            sqlite3.Error: When the copy is no accounts store.
            OSError: When an old groups file cannot be converted.
        """
        from dreamference.accounts.accounts_store import AccountsStore

        AccountsStore(staged, audit_sink=lambda _line: True).db.close()
        cls.drop_pair(staged)
        # A damaged file counts for nobody until it is repaired, and is converted then.
        with suppress(AccountsError):
            AccountsGroups(target.with_name(GROUPS_FILE)).convert()

    @staticmethod
    def drop_pair(path: Path) -> None:
        """Removes the kept pair, and what a stopped copy left; an erased person is in both files."""
        for left in (path.with_name(PAIR_DIR), *path.parent.glob(f".{PAIR_DIR}-*")):
            with suppress(FileNotFoundError):
                shutil.rmtree(left)
