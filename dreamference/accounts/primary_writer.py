"""One accounts-service activation confirmed by a local choice of primary."""

import contextlib
import os
import re
import sqlite3
import subprocess
from collections.abc import Callable, Iterator
from pathlib import Path
from typing import Final

from dreamference.accounts.accounts_error import AccountsError
from dreamference.admin.backups import AdminBackups
from dreamference.config.file_lock import FileLock

CONFIRM: Final = (
    "Cannot confirm this node is still the primary after an account backup or restore. "
    "Pin the replacement with ragon-admin node primary <id>. Only after verifying this "
    "node is the sole writer, run ragon-admin node primary --self."
)


class PrimaryWriter:
    """A backup may travel offline. Only the operator can reassert an isolated writer."""

    @staticmethod
    def promotion(store: Path) -> tuple[str, int]:
        """Read the recorded writer and promotion number from a store or an old backup."""
        if not store.is_file():
            return "", 0
        with contextlib.closing(sqlite3.connect(f"{store.as_uri()}?mode=ro", uri=True)) as db:
            table = db.execute(
                "SELECT 1 FROM sqlite_schema WHERE type='table' AND name='account_promotion'"
            ).fetchone()
            if table is None:
                return "", 0
            row = db.execute("SELECT writer, number FROM account_promotion WHERE id=1").fetchone()
            if row is None:
                return "", 0
            return str(row[0]), int(row[1])

    @staticmethod
    def promote(store: Path, writer: str, previous: int) -> None:
        """Advance the inherited term before this node starts its restored writer."""
        with contextlib.closing(sqlite3.connect(f"{store.as_uri()}?mode=rw", uri=True)) as db, db:
            db.execute("BEGIN IMMEDIATE")
            db.execute(
                "CREATE TABLE IF NOT EXISTS account_promotion "
                "(id INTEGER PRIMARY KEY CHECK(id=1), writer TEXT NOT NULL, number INTEGER NOT NULL)"
            )
            db.execute(
                "INSERT INTO account_promotion VALUES (1, ?, ?) "
                "ON CONFLICT(id) DO UPDATE SET writer=excluded.writer, "
                "number=max(account_promotion.number+1, excluded.number)",
                (writer, previous + 1),
            )

    @staticmethod
    def local_store(store: Path | None) -> bool:
        """Whether the path identifies the normal account store, including an alias."""
        if store is None:
            return True
        canonical = AdminBackups().accounts_path
        if store is not None and store.resolve() != canonical.resolve():
            try:
                if not store.samefile(canonical):
                    return False
            except FileNotFoundError:
                return False
        return True

    @classmethod
    def protected(cls, store: Path | None = None) -> bool:
        """Whether an offline copy of this store could be serving on a different node."""
        return cls.local_store(store) and AdminBackups().account_recovery_possible()

    @classmethod
    @contextlib.contextmanager
    def serving(cls, local: bool, confirmed: bool) -> Iterator[None]:
        """Keep the live writer's authority until its accounts listener stops."""
        if not local:
            yield
            return
        if AdminBackups().account_recovery_possible() and not (confirmed or cls.admit()):
            raise AccountsError(CONFIRM)
        with cls.online():
            yield

    @staticmethod
    @contextlib.contextmanager
    def online() -> Iterator[None]:
        """Keep local admin commands available for the lifetime of the admitted writer."""
        folder = AdminBackups().state_dir
        folder.mkdir(mode=0o700, parents=True, exist_ok=True)
        # Readers only probe this database. Concurrent probes never block each other.
        with contextlib.closing(sqlite3.connect(folder / "writer-online.db")) as lease:
            lease.execute("CREATE TABLE IF NOT EXISTS writer (id INTEGER)")
            lease.execute("BEGIN EXCLUSIVE")
            yield

    @staticmethod
    def has_writer() -> bool:
        """A read-only probe is busy only while the writer holds its exclusive transaction."""
        path = AdminBackups().state_dir / "writer-online.db"
        if not path.is_file():
            return False
        try:
            with contextlib.closing(
                sqlite3.connect(f"{path.as_uri()}?mode=ro", uri=True, timeout=0)
            ) as probe:
                probe.execute("SELECT id FROM writer").fetchone()
        except sqlite3.OperationalError as error:
            if error.sqlite_errorcode == sqlite3.SQLITE_BUSY:
                return True
            raise
        return False

    @staticmethod
    @contextlib.contextmanager
    def activation() -> Iterator[Path]:
        """Serialize the operator's restart with admission of the new service process."""
        folder = AdminBackups().state_dir
        folder.mkdir(mode=0o700, parents=True, exist_ok=True)
        with (folder / "writer.lock").open("a+b") as lock:
            FileLock.lock(lock)
            yield folder / "writer-invocation"

    @staticmethod
    def valid(invocation: str) -> bool:
        """Check the non-null ID systemd allocates for each service activation."""
        return re.fullmatch(r"[a-f0-9]{32}", invocation) is not None and invocation != "0" * 32

    @classmethod
    def admit(cls) -> bool:
        """Consume confirmation for this exact startup, including across simultaneous requests."""
        invocation = os.environ.get("INVOCATION_ID", "")
        if not cls.valid(invocation):
            return False
        with cls.activation() as receipt:
            try:
                if receipt.read_text(encoding="ascii") != invocation:
                    return False
                receipt.unlink()
            except FileNotFoundError:
                return False
        return True

    @classmethod
    def confirm(cls, unit: str, start: Callable[[], bool]) -> None:
        """Start the simple unit under the lock and authorize only its current invocation."""
        with cls.activation() as receipt:
            receipt.unlink(missing_ok=True)
            if not start():
                raise OSError("the accounts service could not start for primary confirmation")
            answer = subprocess.run(
                ["systemctl", "--user", "show", "--property=InvocationID", "--value", unit],
                capture_output=True,
                text=True,
                timeout=15,
                check=False,
            )
            invocation = answer.stdout.strip()
            if answer.returncode or not cls.valid(invocation):
                raise OSError("could not confirm the accounts service invocation")
            receipt.write_text(invocation, encoding="ascii")
