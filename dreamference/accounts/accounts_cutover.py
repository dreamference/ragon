"""The change of an accounts store from release 0.9.12 to people by account ID in the groups file.

The groups file of 0.9.12 names people by username (`groups.py`). A program of that release would
go on reading it so, and its restore and purge would change accounts behind this release's back. At
the first open by this release the store therefore gets a fence: the table `users` is now `people`,
and `users` is a view that calls a function only this release registers on its connections. Every
request of an older program reads `users` first, so an older service that is still running answers
nobody from that moment on, whatever groups file lies beside the store, and neither it nor another
older program opens the store again. This release reads `users` and writes `people`; a connection
that is not made by `AccountsStore` is admitted with `admit`. Triggers that call the same function
guard the changes of who an account is a second time. A copy of the database carries the fence.

A request of the older service that has asked its last question would still read the groups file by
name. On this node's own store the service therefore ends first, with every request in it, and runs
again after the last step. One that does not end leaves everything as it is.

Before the fence the two files are copied as they are, together, to `before-0.9.13`: with both put
back, and only then, release 0.9.12 works again. The next erasure of an account removes that copy.

The steps are in this order, and each open does what is missing: the end of the older service, the
pair, the fence (one transaction), the groups file, the start of the service. A stop between two of
them loses nothing and gives nobody a setting: the old file is read the same way before and after
its conversion, and by this release only.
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
# Beside the store for as long as the service is stopped for the change.
STOPPED_NOTE: Final[str] = ".accounts-service-stopped"
# A running older program shows this name in its error: "no such function: ...".
ADMISSION: Final[str] = "this_accounts_store_needs_ragon_0_9_13"
# What `users` is behind the fence.
FENCE: Final[str] = "view"
PEOPLE: Final[str] = """
CREATE TABLE people (
    user_id TEXT PRIMARY KEY,
    username TEXT NOT NULL,
    username_lower TEXT NOT NULL,
    password_hash TEXT NOT NULL,
    role TEXT NOT NULL,
    service INTEGER NOT NULL DEFAULT 0,
    must_change INTEGER NOT NULL DEFAULT 0,
    created REAL NOT NULL,
    removed REAL
)"""
# These name ADMISSION in full: a text here is compared with the table forms that a rollback knows
# (`ragon-rs/update-rollback/src/table_forms.json`).
USERS: Final[str] = (
    "CREATE VIEW users AS SELECT * FROM people WHERE this_accounts_store_needs_ragon_0_9_13()"
)
# `key_references`: release 0.9.12 inserts into it at every open of a store.
FENCED: Final[dict[str, str]] = {
    "needs_0_9_13_open": """
CREATE TRIGGER IF NOT EXISTS needs_0_9_13_open BEFORE INSERT ON key_references
BEGIN SELECT this_accounts_store_needs_ragon_0_9_13(); END""",
    "needs_0_9_13_create": """
CREATE TRIGGER IF NOT EXISTS needs_0_9_13_create BEFORE INSERT ON people
BEGIN SELECT this_accounts_store_needs_ragon_0_9_13(); END""",
    "needs_0_9_13_erase": """
CREATE TRIGGER IF NOT EXISTS needs_0_9_13_erase BEFORE DELETE ON people
BEGIN SELECT this_accounts_store_needs_ragon_0_9_13(); END""",
    "needs_0_9_13_change": """
CREATE TRIGGER IF NOT EXISTS needs_0_9_13_change
BEFORE UPDATE OF user_id, username, username_lower, removed ON people
BEGIN SELECT this_accounts_store_needs_ragon_0_9_13(); END""",
}


class AccountsCutover:
    """Admits this release's connections and takes an older store over."""

    @staticmethod
    def admit(db: sqlite3.Connection) -> None:
        """Lets a connection of this release read and change accounts; before its first statement."""
        # A build of SQLite can refuse every plain function in a view or a trigger.
        db.execute("PRAGMA trusted_schema = ON")
        db.create_function(ADMISSION, 0, lambda: 1, deterministic=True)

    @classmethod
    def fence(cls, store: "AccountsStore") -> None:
        """Keeps older programs out of the store, or makes an empty one; before its other tables."""
        if cls.fenced(store.db):
            return
        from dreamference.accounts.accounts_service import AccountsService
        from dreamference.accounts.primary_writer import PrimaryWriter

        groups = store.path.with_name(GROUPS_FILE)
        note = store.path.with_name(STOPPED_NOTE)
        # Under the lock: a second open waits here, and then finds the fence.
        with exclusive(groups):
            if cls.fenced(store.db):
                return
            try:
                if cls._kind(store.db) is not None and PrimaryWriter.local_store(store.path):
                    AccountsService.end_older(note)
                cls._make_fence(store, groups)
            except Exception:  # the store is as it was
                AccountsService.start_again(note)
                raise

    @classmethod
    def _make_fence(cls, store: "AccountsStore", groups: Path) -> None:
        """The pair and the fence, in one transaction."""
        with store.db as db:
            db.execute("BEGIN IMMEDIATE")
            if cls.fenced(db):
                return
            if cls._kind(db) is None:
                db.execute(PEOPLE)
            else:
                cls._keep_people(store, groups)
                db.execute("ALTER TABLE users RENAME TO people")
            db.execute(USERS)

    @staticmethod
    def finish(store: "AccountsStore") -> None:
        """The second guard, the groups file in this release's form, and the service again."""
        for trigger in FENCED.values():
            store.db.execute(trigger)
        # A damaged file, or one that cannot be written, stays: reading it fails closed.
        with suppress(OSError, AccountsError):
            AccountsGroups(store.path.with_name(GROUPS_FILE)).convert()
        note = store.path.with_name(STOPPED_NOTE)
        if note.exists():
            from dreamference.accounts.accounts_service import AccountsService

            AccountsService.start_again(note)

    @staticmethod
    def _kind(db: sqlite3.Connection) -> str | None:
        """What `users` is in this store: a table of an older release, this one's view, or nothing."""
        row = db.execute("SELECT type FROM sqlite_master WHERE name = 'users'").fetchone()
        return None if row is None else str(row[0])

    @classmethod
    def fenced(cls, db: sqlite3.Connection) -> bool:
        """Whether older programs are kept out of this store."""
        return cls._kind(db) == FENCE

    @classmethod
    def _keep_people(cls, store: "AccountsStore", groups: Path) -> None:
        """Keeps the pair of a store with accounts; the change goes on without it."""
        if store.db.execute("SELECT 1 FROM users LIMIT 1").fetchone():
            try:
                cls._keep_pair(store.path, groups)
            except (OSError, sqlite3.Error) as error:
                # Every setting stays in the converted file; only the way back is missing.
                store.audit("accounts-copy", "-", PAIR_DIR, type(error).__name__)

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
