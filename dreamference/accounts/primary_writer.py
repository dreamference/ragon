"""Accounts writer admission after emergency promotion."""

import contextlib
import sqlite3
from collections.abc import Callable, Iterator
from pathlib import Path

from dreamference.accounts.accounts_error import AccountsError
from dreamference.admin.backups import AdminBackups


class PrimaryWriter:
    """Track the authority carried by the account store and check its paired peers."""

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
    def replaces(store: Path) -> list[str]:
        """The former writers of this restored store, including earlier generations."""
        with contextlib.closing(sqlite3.connect(f"{store.as_uri()}?mode=ro", uri=True)) as db:
            return [row[0] for row in db.execute("SELECT node FROM account_former_writers")]

    @staticmethod
    def promote(store: Path, writer: str, previous: int, former: str) -> None:
        """Advance the inherited term before this node starts its restored writer."""
        with contextlib.closing(sqlite3.connect(f"{store.as_uri()}?mode=rw", uri=True)) as db, db:
            db.execute("BEGIN IMMEDIATE")
            db.execute("CREATE TABLE IF NOT EXISTS account_former_writers (node TEXT PRIMARY KEY)")
            db.execute("INSERT OR IGNORE INTO account_former_writers VALUES (?)", (former,))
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

    @staticmethod
    def notice() -> str:
        """The last observation made by the accounts process, shown in Admin."""
        from dreamference.node.node_settings import NodeSettings

        if NodeSettings.pinned_primary():
            return ""
        value = NodeSettings.read_value("account_writer_notice")
        return value if isinstance(value, str) else ""

    @staticmethod
    def refusal() -> str:
        """A proved later primary stays authoritative across process restarts and outages."""
        from dreamference.node.node_settings import NodeSettings

        replacement = NodeSettings.read_value("account_writer_replaced_by")
        if not replacement:
            return ""
        return (
            f"Local account writes and sign-in are closed. Paired node {replacement} "
            f"was promoted later. Run ragon-admin node primary {replacement} to rejoin."
        )

    @classmethod
    def check(cls, log: Callable[[str], None], *, startup: bool = False) -> None:
        """Ask the known paired nodes before opening the store and during service."""
        from dreamference.node.node_settings import NodeSettings
        from dreamference.node.promotion_status import PromotionStatus

        refusal = cls.refusal()
        if refusal:
            raise AccountsError(refusal)
        store = AdminBackups().accounts_path
        _, local_number = cls.promotion(store)
        replies = PromotionStatus.peers()
        for peer, number in replies:
            if number > local_number:
                NodeSettings.write_value("account_writer_replaced_by", peer)
                refusal = cls.refusal()
                NodeSettings.write_value("account_writer_notice", refusal)
                raise AccountsError(refusal)
        notice = "" if replies else "No other paired node could be asked. Local accounts are open."
        if cls.notice() != notice:
            NodeSettings.write_value("account_writer_notice", notice or None)
            if notice:
                log(notice)
        elif startup and notice:
            log(notice)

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
