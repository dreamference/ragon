"""Moving a second person's chat threads out of the owner's Ragon home into their own root.

A node shared by two people once ran both their Signal bridges against the owner's Ragon home
(`~/.ragon`), so the second person's threads sit among the owner's. When that person gets an
account of their own, `ragon-admin node user move-threads` moves exactly the threads their bridge
started into their own root (a Ragon home of their own, served by its own `ragon web`), and no
other: a thread moves only when it is listed in their bridge's `conversation.json`, was started by
a Signal bridge, is not listed by the owner's bridge, and shares nothing with a thread that stays.
Every other Signal thread is reported as uncertain and left where it is.

Nothing is lost on the way: the tool copies first (rollout, Ask folder, shell snapshots, every
database row keyed by the thread, its lines in `session_index.jsonl` and `history.jsonl`),
compares the copies byte for byte and row for row, backs up what it changes in the owner's home,
and only then removes the threads there. Any failure restores the owner's home from that backup
and removes the partial copy. The manifest is written before the removal starts, so a move that is
killed there can be undone from it. It holds the sha256 of every file under the
owner's `ask/`, `sessions/` and `archived_sessions/` before and after, the moved items, and the
uncertain list.
"""

import collections
import contextlib
import ctypes
import datetime
import hashlib
import itertools
import json
import os
import shutil
import sqlite3
import stat
import subprocess
import tempfile
from collections.abc import Callable, Iterable, Iterator
from pathlib import Path
from typing import Any, BinaryIO, Final

from dreamference.accounts.accounts_remote_io import read_json_strict, write_json
from dreamference.accounts.accounts_store import AccountsError
from dreamference.config.file_lock import FileLock

SIGNAL_ORIGINATORS: Final[frozenset[str]] = frozenset({"ragon-signal", "ling-signal"})
DATABASES: Final[tuple[str, ...]] = (
    "state_5.sqlite",
    "thread_history_1.sqlite",
    "logs_2.sqlite",
    "goals_1.sqlite",
    "memories_1.sqlite",
    "memories_v2_1.sqlite",
    "queue_1.sqlite",
)
# What SQLite keeps beside a database until it is checkpointed or its transaction ends.
SIDECARS: Final[tuple[str, ...]] = ("-wal", "-journal")
THREADS_DB: Final[str] = "state_5.sqlite"
THREADS_TABLE: Final[str] = "threads"
ID_COLUMN: Final[str] = "id"
THREAD_COLUMN: Final[str] = "thread_id"
ROLLOUT_COLUMN: Final[str] = "rollout_path"
CWD_COLUMN: Final[str] = "cwd"
LOGS_TABLE: Final[str] = "logs"
EDGES_TABLE: Final[str] = "thread_spawn_edges"
MIGRATIONS_TABLE: Final[str] = "_sqlx_migrations"
SESSION_META: Final[str] = "session_meta"
AFTER_CONTENT: Final[str] = "afterContent"
# Only in the manifest of a move that has not finished: what the root holds during the removal.
ROOT_CONTENT: Final[str] = "rootContent"
# What a refused restore says of a home or root, after its path.
USED: Final[str] = "was used since the move; nothing was restored"
DATABASE_FACTS: Final[tuple[str, ...]] = ("user_version", "application_id")
# A database's header without what a deleted row changes: its counters, its size and free pages.
HEADER_FACTS: Final[tuple[slice, ...]] = (slice(0, 24), slice(40, 92))
ALREADY: Final[str] = "already"
# A stopped removal whose leftovers are all in the root: the next run finishes it.
FINISH: Final[str] = "finish"
# One move or restore at a time holds this in each home it changes.
LOCK_FILE: Final[str] = ".move-threads.lock"
PARTLY: Final[str] = (
    "an earlier move of it was stopped during the removal: undo that move with --restore and its"
    " manifest, then run this again"
)
RESTORE_STARTED: Final[str] = "restore-started"  # in the backup folder while a restore writes
LINK: Final[str] = "-> "
# Where rollouts live: by date, and flat once their thread is archived.
ROLLOUT_FOLDERS: Final[tuple[str, ...]] = ("sessions", "archived_sessions")
ROLLOUT_PREFIXES: Final[tuple[str, ...]] = tuple(f"{name}/" for name in ROLLOUT_FOLDERS)
# In a manifest whose files and digests cover the archived rollouts; earlier ones do not.
ARCHIVED: Final[str] = "archived"
PARENT_SEGMENT: Final[str] = ".."
INDEX_FILES: Final[tuple[tuple[str, str], ...]] = (
    ("session_index.jsonl", "id"),
    ("history.jsonl", "session_id"),
)
CHAT_MAP: Final[str] = "chat/threads.json"
SERVED_ACCOUNT: Final[str] = "web/served-account.json"
# The folders of a home a move changes or compares: no other home may lie inside them.
MANAGED: Final[tuple[str, ...]] = ("ask", *ROLLOUT_FOLDERS, "shell_snapshots")
PROC_FDS: Final[Path] = Path("/proc/self/fd")
LSOF: Final[str] = "/usr/sbin/lsof"
LSOF_TIMEOUT_S: Final[int] = 30
WINDOWS_OS_NAME: Final[str] = "nt"
WIN_GENERIC_READ: Final[int] = 0x80000000
WIN_SHARE_NONE: Final[int] = 0
WIN_OPEN_EXISTING: Final[int] = 3
WIN_ATTR_NORMAL: Final[int] = 0x80
WIN_ERROR_FILE_NOT_FOUND: Final[int] = 2
WIN_ERROR_PATH_NOT_FOUND: Final[int] = 3
WIN_ERROR_SHARING_VIOLATION: Final[int] = 32
WIN_ERROR_LOCK_VIOLATION: Final[int] = 33
RM_CCH_APP_NAME: Final[int] = 256
RM_CCH_SVC_NAME: Final[int] = 64
RM_SESSION_KEY_CHARS: Final[int] = 33
RM_ERROR_MORE_DATA: Final[int] = 234
PROJECT_TABLES: Final[tuple[str, ...]] = ("[projects.", '[projects."')
PRIVATE_DIR: Final[int] = 0o700
PRIVATE_FILE: Final[int] = 0o600


class AccountsThreadMove:
    """Plans, performs and verifies a thread move from one Ragon home to another."""

    @classmethod
    def conversation_threads(cls, path: Path) -> list[str]:
        """The thread ids a Signal bridge's `conversation.json` names (current first, then recent).

        Args:
            path: The bridge's `conversation.json` (or a copy of it).

        Returns:
            list[str]: The ids, without repeats.
        """
        value = json.loads(path.read_text(encoding="utf-8"))
        ids = [value.get("current")] + [entry.get("id") for entry in value.get("recent") or []]
        return list(dict.fromkeys(i for i in ids if isinstance(i, str) and i))

    @classmethod
    def refuse_shared(cls, home: Path, root: Path) -> None:
        """Refuses a root that is the owner's home, or lies in its threads' folders (or it in them).

        Args:
            home: The owner's Ragon home.
            root: The person's root.

        Raises:
            AccountsError: A move between the two would write into, and could delete, its source.
        """
        if cls._same_folder(home, root):
            raise AccountsError(f"{root} is the owner's home itself: give their own --root")
        for outer, inner in ((home, root), (root, home)):
            within = inner.resolve()
            for name, folder in itertools.product(MANAGED, (within, *within.parents)):
                if cls._same_folder(outer / name, folder):
                    raise AccountsError(
                        f"{root} and the owner's home {home} overlap: {inner} lies in"
                        f" {outer / name}"
                    )

    @classmethod
    def _same_folder(cls, one: Path, other: Path) -> bool:
        """Whether two paths lead to one folder, whatever case or links they are written with."""
        if one.resolve() == other.resolve():
            return True
        return one.exists() and other.exists() and one.samefile(other)

    @classmethod
    def _refuse_served(cls, root: Path, user_id: str) -> None:
        """Refuses a root whose `ragon web` serves another account, or one that cannot be read."""
        served = root / SERVED_ACCOUNT
        if not served.exists():
            return
        try:
            value = json.loads(served.read_text(encoding="utf-8"))
        except ValueError:
            value = None
        if not isinstance(value, dict) or value.get("user_id") != user_id:
            raise AccountsError(f"{root} belongs to another account (see {served})")

    @classmethod
    def prepare_root(cls, home: Path, root: Path, user_id: str) -> list[str]:
        """Creates a person's root: 0700, the owner's model settings without the owner's projects.

        Args:
            home: The owner's Ragon home (read only).
            root: The person's root.
            user_id: The account id the root's `ragon web` serves.

        Returns:
            list[str]: What was created; empty when the root was ready.

        Raises:
            AccountsError: The root is the owner's home, or belongs to another account.
        """
        cls.refuse_shared(home, root)
        web = cls._checked_rollout_path(root, "web")
        sessions = cls._checked_rollout_path(root, "sessions")
        ask = cls._checked_rollout_path(root, "ask")
        cls._refuse_served(root, user_id)
        made: list[str] = []
        for folder in (root, web, sessions, ask):
            if not folder.is_dir():
                folder.mkdir(mode=PRIVATE_DIR, parents=True)
                made.append(str(folder))
            folder.chmod(PRIVATE_DIR)
        config = root / "config.toml"
        if not config.exists() and (home / "config.toml").exists():
            cls._write_private(config, cls._config_without_projects(home / "config.toml"))
            made.append(str(config))
        served = root / SERVED_ACCOUNT
        wanted = json.dumps({"user_id": user_id}) + "\n"
        if not served.exists() or served.read_text(encoding="utf-8") != wanted:
            cls._write_private(served, wanted)
            made.append(str(served))
        return made

    @classmethod
    def plan(cls, home: Path, root: Path, take: list[str], keep: list[str]) -> dict[str, Any]:
        """Decides which threads move, which already moved, and which are uncertain.

        Args:
            home: The owner's Ragon home.
            root: The person's root.
            take: Thread ids the person's bridge names.
            keep: Thread ids the owner's bridge names.

        Returns:
            dict[str, Any]: `move` (ids), `already` (ids), `finish` (ids whose stopped removal
            `finish` completes), `uncertain` (id, reason, created), and `uninspected_rollouts`
            (relative paths of compressed rollouts whose origin could not be checked).
        """
        facts: dict[str, Any] = {
            "signal": cls._signal_threads(home),
            "keep": set(keep),
            "chat_map": cls._read(home / CHAT_MAP),
            "folders": cls._ask_folders(home),
        }
        move: list[str] = []
        already: list[str] = []
        uncertain: list[dict[str, str]] = []
        finish: list[str] = []
        for thread in take:
            reason = cls._refusal(home, root, thread, facts)
            if reason == ALREADY:
                already.append(thread)
            elif reason == FINISH:
                finish.append(thread)
            elif reason:
                uncertain.append(cls._uncertain(facts, thread, reason))
            else:
                move.append(thread)
        for thread in sorted(set(facts["signal"]) - set(take) - set(keep)):
            reason = "started by a Signal bridge but named by neither bridge"
            uncertain.append(cls._uncertain(facts, thread, reason))
        return {
            "move": move,
            "already": already,
            "finish": finish,
            "uncertain": uncertain,
            "uninspected_rollouts": [
                path.relative_to(home).as_posix()
                for path in cls._session_paths(home, "rollout-*.jsonl.zst")
                if path.is_file()
            ],
        }

    @classmethod
    @contextlib.contextmanager
    def locked(cls, *homes: Path, create_root: Path | None = None) -> Iterator[None]:
        """Holds the homes for one move or restore; a second one is refused.

        Args:
            *homes: The homes it changes.
            create_root: The destination of a move, which must be locked even on its first use.

        Raises:
            AccountsError: Another move or restore holds one of them, or something other than a
                plain file has the lock's name.
        """
        if create_root is not None:
            try:
                create_root.mkdir(mode=PRIVATE_DIR, parents=True, exist_ok=True)
            except OSError as error:
                raise AccountsError(
                    f"{create_root} cannot be prepared for the move: {error}"
                ) from error
        with contextlib.ExitStack() as held:
            for home in sorted({home.resolve() for home in homes if home.is_dir()}):
                handle = held.enter_context(cls._lock_file(home / LOCK_FILE))
                try:
                    FileLock.lock(handle, wait=False)
                except BlockingIOError:
                    raise AccountsError(
                        f"another move-threads or --restore is running on {home}: run this again"
                        " when it has finished"
                    ) from None
                held.callback(FileLock.unlock, handle)
            yield

    @classmethod
    def _lock_file(cls, path: Path) -> BinaryIO:
        """Opens a lock file without following a link: under sudo a home is another user's."""
        flags = os.O_RDWR | os.O_CREAT | getattr(os, "O_NOFOLLOW", 0)
        flags |= getattr(os, "O_NONBLOCK", 0)
        try:
            if path.is_symlink():  # where there is no O_NOFOLLOW
                raise OSError("it is a link")
            descriptor = os.open(path, flags, PRIVATE_FILE)
            if not stat.S_ISREG(os.fstat(descriptor).st_mode):
                os.close(descriptor)
                raise OSError("it is not a plain file")
        except OSError as error:
            raise AccountsError(f"{path} cannot be the move's lock: {error}") from error
        return os.fdopen(descriptor, "r+b")

    @classmethod
    def finish(cls, home: Path, root: Path, threads: list[str]) -> None:
        """Completes a stopped removal: takes from the owner's home what is left of each thread.

        Args:
            home: The owner's Ragon home.
            root: The person's root.
            threads: The ids `plan` put in `finish`.

        Raises:
            AccountsError: A database is open, or the root does not hold all that is left.
        """
        if threads:
            cls._refuse_open(home, root)
        for thread in threads:
            item = cls._left_to_remove(home, root, thread)
            if item is None:
                raise AccountsError(f"thread {thread}: {PARTLY}")
            cls._remove(home, {thread: item})

    @classmethod
    def move(
        cls,
        home: Path,
        root: Path,
        threads: list[str],
        backup: Path,
        *,
        dry_run: bool = False,
        copied: Callable[[dict[str, Any]], None] | None = None,
    ) -> dict[str, Any]:
        """Moves the planned threads, verifying each step; any failure restores the owner's home.

        The caller holds both homes with `locked`, from its plan until the manifest is written.

        Args:
            home: The owner's Ragon home.
            root: The person's root (made by `prepare_root`).
            threads: The ids `plan` put in `move`.
            backup: A new folder for the backup of what changes in the owner's home.
            dry_run: Only measure: what would be copied, nothing written.
            copied: Called with the result so far (no `after` yet) when every copy is verified and
                before anything is removed; what it keeps is enough for `restore`.

        Returns:
            dict[str, Any]: `before`/`after` manifests of both homes and the moved items.

        Raises:
            AccountsError: The root is the owner's home, or the move did not verify; it says
                whether the owner's home was restored.
        """
        cls.refuse_shared(home, root)
        if not dry_run:
            cls._refuse_open(home, root)
        before = {"home": cls.manifest(home), "root": cls.manifest(root)}
        items = {thread: cls._items(home, thread) for thread in threads}
        cls._check_rollout_targets(items, root)
        result: dict[str, Any] = {
            "home": str(home),
            "root": str(root),
            "before": before,
            "moved": items,
            "backup": str(backup),
            ARCHIVED: True,
        }
        if dry_run or not threads:
            result["after"] = before
            return result
        cls._checkpoint_databases(home)
        cls._backup(home, backup, items)
        stopped: dict[str, Any] | None = None
        try:
            for thread, item in items.items():
                cls._copy(home, root, thread, item)
            cls._verify_copies(root, items)
            rows = cls._content(root)
            cls._checkpoint_databases(root)
            stopped = {**result, ROOT_CONTENT: {"rows": rows, "files": cls._file_digests(root)}}
            if copied is not None:
                copied(stopped)
            cls._remove(home, items)
            after = {"home": cls.manifest(home), "root": cls.manifest(root)}
            cls._verify_after(before, after, items)
            cls._checkpoint_databases(home)
            cls._checkpoint_databases(root)
            after_content = cls._restore_state(home, root)
        except BaseException as error:  # Ctrl-C too: the threads must not stay half moved
            try:
                if stopped is None:  # the owner's home is still whole: only the copy goes
                    cls._remove_copy(root, items)
                else:  # as --restore does it, which can go on from here when this is cut off
                    cls._restore_locked(stopped, home, root, backup)
            except Exception as failed:
                raise AccountsError(
                    f"the move did not verify ({error}) and could not be undone ({failed})."
                    f" Keep both homes and the backup at {backup}; undo the move with --restore"
                    " and its manifest"
                ) from failed
            if not isinstance(error, Exception):
                raise
            message = f"the move did not verify ({error}); the owner's home was restored"
            raise AccountsError(message) from error
        result["after"] = after
        result[AFTER_CONTENT] = after_content
        return result

    @classmethod
    def write_manifest(cls, path: Path, record: dict[str, Any]) -> None:
        """Writes a move's manifest, 0600; it is on the disk when this returns.

        Args:
            path: The manifest.
            record: What `move` returned or handed to `copied`.
        """
        cls._write_private(path, json.dumps(record, indent=1) + "\n")

    @classmethod
    def restore(cls, record: dict[str, Any], manifest: Path | None = None) -> dict[str, Any]:
        """Undoes a move from its manifest: the owner's home as it was before, the root's copy gone.

        Only sound while nothing has used the owner's home or the person's root since the move:
        the databases come back from the backup. Both are compared with the manifest's `after`
        and its file digests before restoring, and the result with its `before`. A stopped
        restore resumes only when every file matches a recorded checkpoint. The manifest
        of a move that was killed has no `after`: then the owner's home must be at a stage of that
        removal, and the root as the move left it.

        Args:
            record: The manifest `move` wrote (`home`, `root`, `backup`, `moved`, `before`).
            manifest: Where `record` was read; it is read again when the homes are held, because
                a move may have finished in between.

        Returns:
            dict[str, Any]: The owner's home's manifest after the restore.

        Raises:
            AccountsError: A database is open, the home or root was used since the move, or the
                home differs from its manifest afterwards.
        """
        home, root = Path(record["home"]), Path(record["root"])
        with cls.locked(home, root):
            if manifest is not None:
                record.clear()  # the caller's record too: it names the threads put back
                record.update(json.loads(manifest.read_text(encoding="utf-8")))
                if (Path(record["home"]), Path(record["root"])) != (home, root):
                    raise AccountsError(f"{manifest} changed while it was read: run this again")
            backup = Path(record["backup"])
            if not backup.is_dir():
                raise AccountsError(f"no backup at {backup}: this manifest records no move")
            files = cls._checked_rollout_path(backup, "files")
            cls._check_rollout_targets(record["moved"], home, root, files)
            try:
                return cls._restore_locked(record, home, root, backup)
            except AccountsError as error:
                raise AccountsError(
                    f"{manifest or 'move manifest'}: {error}. Keep both homes and the backup "
                    f"at {backup}; recover the files you need by hand."
                ) from error

    @classmethod
    def _restore_locked(
        cls, record: dict[str, Any], home: Path, root: Path, backup: Path
    ) -> dict[str, Any]:
        cls._refuse_open(home, root)
        started = backup / RESTORE_STARTED
        archived = ARCHIVED in record
        # Until every check has passed, SQLite recovers copies only: a refusal writes nothing.
        raw_state = cls._restore_state(home, root, archived=archived)
        with tempfile.TemporaryDirectory(dir=backup) as folder:
            recovered = {"home": Path(folder) / "home", "root": Path(folder) / "root"}
            cls._recover_copies(home, recovered["home"])
            cls._recover_copies(root, recovered["root"])
            state = {key: files.copy() for key, files in raw_state.items()}
            for key, copies in recovered.items():
                state[key].update(cls._database_digests(cls._databases(copies)))
            try:
                checkpoint = read_json_strict(started, any_size=True)  # it grows with the history
            except AccountsError as error:
                raise AccountsError(f"{started} could not be verified") from error
            if checkpoint is None:
                cls._verify_restore_start(record, home, root, state, recovered["home"])
            elif checkpoint == cls._aggregate(state):
                checkpoint = None  # an exact match for a pre-upgrade checkpoint
            else:
                cls._verify_checkpoint(home, root, state, checkpoint, started)
            cls._restore_verified(
                record, (home, root), state, checkpoint, recovered["root"], raw_state
            )
        now = cls.manifest(home, standalone=True, archived=archived)
        if now != record["before"]["home"]:
            raise AccountsError("after the restore the owner's home differs from its manifest")
        started.unlink()
        return now

    @classmethod
    def _restore_verified(
        cls,
        record: dict[str, Any],
        homes: tuple[Path, Path],
        state: dict[str, dict[str, str]],
        checkpoint: dict[str, Any] | None,
        recovered: Path,
        raw_state: dict[str, dict[str, str]],
    ) -> None:
        """Restores the homes `state` describes; `recovered` has the root's recovered databases."""
        home, root = homes
        backup, moved = Path(record["backup"]), record["moved"]
        started = backup / RESTORE_STARTED
        # Stage on each volume. A rename or unlink is the only change to a live file.
        # The staging directories lie outside the trees counted by the manifest.
        with tempfile.TemporaryDirectory(dir=home) as h, tempfile.TemporaryDirectory(dir=root) as r:
            staged = {"home": Path(h), "root": Path(r)}
            final = cls._stage_restore(root, backup, moved, staged, state, recovered)
            if checkpoint is not None and checkpoint["final"] != final:
                raise AccountsError(f"{started} no longer matches the staged restore")
            archived = ARCHIVED in record
            if cls._restore_state(home, root, archived=archived) != raw_state:
                raise AccountsError("one of the homes changed while it was checked")
            for top in (home, root):
                cls._recover_journals(top)
                cls._require_standalone(top)
            if cls._restore_state(home, root, archived=archived) != state:
                raise AccountsError("one of the homes changed while it was checked")
            if checkpoint is None:
                write_json(started, {"initial": state, "final": final}, any_size=True)
                cls._sync(backup)
            for key, top in (("home", home), ("root", root)):
                cls._publish_restore(top, staged[key], state[key], final[key])
            cls._remove_empty_folders(root, moved)

    @classmethod
    def _stage_restore(
        cls,
        root: Path,
        backup: Path,
        moved: dict[str, dict[str, Any]],
        staged: dict[str, Path],
        state: dict[str, dict[str, str]],
        recovered: Path,
    ) -> dict[str, dict[str, str]]:
        for path in cls._databases(root):
            source = cls._recovered_or_live(recovered, root, path.name)
            shutil.copy2(source, staged["root"] / path.name)
        for name, _ in INDEX_FILES:
            if (root / name).exists():
                shutil.copy2(root / name, staged["root"] / name)
        cls._restore(staged["home"], staged["root"], backup, moved)
        final = {key: files.copy() for key, files in state.items()}
        for item in moved.values():
            for rel in item["files"]:
                final["root"].pop(rel, None)
        for key, folder in staged.items():
            final[key].update(
                (rel, digest) for rel, digest in cls._file_digests(folder).items() if digest
            )
        for name, _ in INDEX_FILES:  # "" when it held only the moved threads' lines
            final["root"][name] = cls._digest(staged["root"] / name)
        return final

    @classmethod
    def _recover_copies(cls, top: Path, copies: Path) -> None:
        """Copies each database that has a WAL or journal, with both, and recovers the copies."""
        copies.mkdir(mode=PRIVATE_DIR)
        for path in cls._databases(top):
            sidecars = [path.with_name(path.name + suffix) for suffix in SIDECARS]
            left = [sidecar for sidecar in sidecars if sidecar.exists()]
            for source in [path, *left] if left else []:
                shutil.copy2(source, copies / source.name)
        cls._recover_journals(copies, of=top)
        cls._require_standalone(copies, of=top)

    @classmethod
    def _recovered_or_live(cls, copies: Path, top: Path, name: str) -> Path:
        return copies / name if (copies / name).exists() else top / name

    @classmethod
    def _recover_journals(cls, top: Path, *, of: Path | None = None) -> None:
        """Lets SQLite take back or finish what a killed process left beside a database."""
        for path in cls._databases(top):
            if not any(Path(str(path) + suffix).exists() for suffix in SIDECARS):
                continue
            try:
                with contextlib.closing(cls._open(path)) as db:
                    cls._recover_journal(db)
            except sqlite3.Error as error:
                named = (of or top) / path.name
                raise AccountsError(f"SQLite could not recover {named}: {error}") from error

    @classmethod
    def _recover_journal(cls, db: sqlite3.Connection) -> None:
        db.execute("SELECT COUNT(*) FROM sqlite_schema").fetchone()
        db.execute("PRAGMA wal_checkpoint(TRUNCATE)").fetchone()
        if db.execute("PRAGMA journal_mode").fetchone() == ("delete",):
            # SQLite leaves a journal it has no use for; this change of mode removes it.
            db.execute("PRAGMA journal_mode=TRUNCATE").fetchone()
            db.execute("PRAGMA journal_mode=DELETE").fetchone()

    @classmethod
    def _verify_checkpoint(
        cls,
        home: Path,
        root: Path,
        state: dict[str, dict[str, str]],
        checkpoint: dict[str, dict[str, dict[str, str]]],
        started: Path,
    ) -> None:
        # The changed files must form a prefix of the publication order.
        pending = False
        for key, top in (("home", home), ("root", root)):
            try:
                initial, final = checkpoint["initial"][key], checkpoint["final"][key]
                names = initial.keys() | final.keys() | state[key].keys()
            except (KeyError, TypeError, AttributeError) as error:
                raise AccountsError(f"{started} has no verified checkpoint for {top}") from error
            for name in sorted(names):
                actual = state[key].get(name)
                if actual == initial.get(name):
                    pending |= actual != final.get(name)
                elif pending or actual != final.get(name):
                    raise AccountsError(f"{top / name} changed since the restore checkpoint")

    @classmethod
    def _publish_restore(
        cls, top: Path, stage: Path, live: dict[str, str], final: dict[str, str]
    ) -> None:
        for rel in sorted(live.keys() | final.keys()):
            if live.get(rel) == final.get(rel):
                continue
            target = top / rel
            folders = cls._to_be_made(target.parent)
            if final.get(rel):
                target.parent.mkdir(mode=PRIVATE_DIR, parents=True, exist_ok=True)
                source = stage / rel
                if not source.is_symlink():
                    cls._sync(source)
                source.replace(target)
            else:
                target.unlink()
            for folder in folders:
                cls._sync(folder)

    @classmethod
    def _remove_empty_folders(cls, root: Path, items: dict[str, dict[str, Any]]) -> None:
        for item in items.values():
            if not item["folder"]:
                continue
            folder = root / "ask" / item["folder"]
            for directory in [*sorted(folder.rglob("*"), reverse=True), folder]:
                if directory.is_dir() and not directory.is_symlink():
                    directory.rmdir()

    @classmethod
    def _verify_restore_start(
        cls,
        record: dict[str, Any],
        home: Path,
        root: Path,
        state: dict[str, dict[str, str]],
        recovered: Path,
    ) -> None:
        if AFTER_CONTENT in record:
            recorded = record[AFTER_CONTENT]
            aggregate = cls._aggregate(state)
            for key, top in (("home", home), ("root", root)):
                if isinstance(recorded, dict) and recorded.get(key) == aggregate[key]:
                    continue  # older complete physical fingerprint
                cls._verify_files(
                    top, state[key], recorded.get(key) if isinstance(recorded, dict) else None
                )
            return
        if record.get("after") or not isinstance(record.get(ROOT_CONTENT), dict):
            raise AccountsError(f"cannot prove whether {root} was used since the move")
        cls._verify_files(root, state["root"], record[ROOT_CONTENT].get("files"))
        cls._verify_owner_removal(record, home, state["home"], recovered)

    @classmethod
    def _verify_owner_removal(
        cls, record: dict[str, Any], home: Path, live: dict[str, str], recovered: Path
    ) -> None:
        backup, moved = Path(record["backup"]), record["moved"]
        expected = dict(record["before"]["home"]["files"])
        for rel in {rel for item in moved.values() for rel in item["files"]}:
            if rel not in live:
                expected.pop(rel, None)
        for name in (*DATABASES, *dict(INDEX_FILES)):
            path, current = backup / name, cls._recovered_or_live(recovered, home, name)
            expected[name] = cls._digest(path)
            if not (path.is_file() and current.is_file()) or expected[name] == live[name]:
                continue
            with tempfile.TemporaryDirectory(dir=backup) as folder:
                copy = Path(folder) / name
                shutil.copy2(path, copy)
                try:
                    gone = [t for t in moved if not cls._names_thread(current, t)]
                    cls._remove_from(copy, gone)
                    # A second run removes thread by thread: the same content in other pages.
                    same = name in DATABASES and cls._stored(copy) == cls._stored(current)
                    expected[name] = live[name] if same else cls._digest(copy)
                except (sqlite3.Error, UnicodeError) as error:
                    raise AccountsError(f"cannot verify {home / name}: {error}") from error
        for name in DATABASES:
            for suffix in SIDECARS:
                expected[name + suffix] = ""
        cls._verify_files(home, live, expected)

    @classmethod
    def _verify_files(cls, top: Path, live: dict[str, str], saved: object) -> None:
        if not isinstance(saved, dict):
            raise AccountsError(f"{top} {USED}")
        for name in live.keys() | saved.keys():
            if live.get(name) != saved.get(name):
                raise AccountsError(f"{top / name} {USED}")

    @classmethod
    def _names_thread(cls, path: Path, thread: str) -> bool:
        """Whether a database or an index file still has a row or line of a thread."""
        if path.name not in DATABASES:
            text = cls._read(path)
            return bool(cls._index_lines(text, dict(INDEX_FILES)[path.name], thread)[0])
        with contextlib.closing(cls._open(path, read_only=True, standalone=True)) as db:
            return any(
                db.execute(f'SELECT 1 FROM "{table}" WHERE "{column}"=?', (thread,)).fetchone()
                for table, column in cls._thread_tables(db)
            )

    @classmethod
    def _content(cls, home: Path, *, archived: bool = True) -> str:
        """One digest of what a move handles in a home; the databases count by their rows."""
        content = {**cls._manifest_files(home, archived=archived), **cls._parts(home)}
        return hashlib.sha256(json.dumps(content, sort_keys=True).encode()).hexdigest()

    @classmethod
    def _parts(cls, home: Path) -> dict[str, str]:
        """A digest for each database (of its schema and rows) and each index file of a folder."""
        return {name: cls._part(home / name) for name in (*DATABASES, *dict(INDEX_FILES))}

    @classmethod
    def _part(cls, path: Path) -> str:
        """A digest of an index file's bytes, or of a database whatever its pages look like."""
        if path.name not in DATABASES:
            return cls._digest(path)
        if not path.exists():
            return ""
        with contextlib.closing(cls._open(path, read_only=True)) as db:
            query = (
                "SELECT type='table', name, tbl_name, sql, type FROM sqlite_master ORDER BY 2, 5"
            )
            schema = db.execute(query).fetchall()
            facts = [db.execute(f"PRAGMA {name}").fetchone() for name in DATABASE_FACTS]
            # Not decoded, as a text may not be UTF-8, and marked: a blob of its bytes differs.
            db.text_factory = lambda value: ("text", value)
            tables: dict[str, str] = {}
            for table in (name for is_table, name, *_ in schema if is_table):
                rows = db.execute(f'SELECT * FROM "{table}"')
                tables[table] = f"{cls._rows_sum(rows):x}"
        return hashlib.sha256(json.dumps([schema, facts, tables]).encode()).hexdigest()

    @classmethod
    def _stored(cls, path: Path) -> list[Any]:
        """All that a standalone database holds, hidden row ids and settings included."""
        with path.open("rb") as handle:
            header = handle.read(HEADER_FACTS[-1].stop)
        with contextlib.closing(cls._open(path, read_only=True, standalone=True)) as db:
            query = "SELECT type='table', name, tbl_name, sql, type FROM sqlite_master"
            schema = db.execute(query).fetchall()
            db.text_factory = lambda value: ("text", value)  # a blob of its bytes differs
            tables: dict[str, int] = {}
            for table in (name for is_table, name, *_ in schema if is_table):
                try:
                    rows = db.execute(f'SELECT _rowid_, * FROM "{table}"')
                except sqlite3.OperationalError:  # a table without row ids
                    rows = db.execute(f'SELECT * FROM "{table}"')
                tables[table] = cls._rows_sum(rows)
        return [*(header[part] for part in HEADER_FACTS), sorted(map(repr, schema)), tables]

    @classmethod
    def _rows_sum(cls, rows: Iterator[tuple[Any, ...]]) -> int:
        """One number for a table's rows: a sum, so the order they come in does not count."""
        return sum(
            int.from_bytes(hashlib.sha256(repr(row).encode()).digest(), "big") for row in rows
        )

    @classmethod
    def _file_digests(cls, home: Path, *, archived: bool = True) -> dict[str, str]:
        return {
            **cls._manifest_files(home, archived=archived),
            **cls._database_digests(home / name for name in DATABASES),
            **{name: cls._digest(home / name) for name in dict(INDEX_FILES)},
        }

    @classmethod
    def _database_digests(cls, paths: Iterable[Path]) -> dict[str, str]:
        """File name -> digest of each database and its sidecars, "" for one that is not there."""
        files = [path.with_name(path.name + end) for path in paths for end in ("", *SIDECARS)]
        return {path.name: cls._digest(path) for path in files}

    @classmethod
    def _restore_state(
        cls, home: Path, root: Path, *, archived: bool = True
    ) -> dict[str, dict[str, str]]:
        return {
            "home": cls._file_digests(home, archived=archived),
            "root": cls._file_digests(root, archived=archived),
        }

    @classmethod
    def _aggregate(cls, state: dict[str, dict[str, str]]) -> dict[str, str]:
        return {
            key: hashlib.sha256(json.dumps(files, sort_keys=True).encode()).hexdigest()
            for key, files in state.items()
        }

    @classmethod
    def _checkpoint_databases(cls, home: Path) -> None:
        for path in cls._databases(home):
            with contextlib.closing(cls._open(path)) as db:
                if db.execute("PRAGMA wal_checkpoint(TRUNCATE)").fetchone()[0]:
                    raise AccountsError(f"could not checkpoint {path}")
        cls._require_standalone(home)

    @classmethod
    def _require_standalone(cls, home: Path, *, of: Path | None = None) -> None:
        for path in cls._databases(home):
            for suffix in SIDECARS:
                if Path(str(path) + suffix).exists():
                    named = (of or home) / path.name
                    raise AccountsError(
                        f"{named}{suffix} prevents verifying a standalone copy of {named}"
                    )

    @classmethod
    def manifest(
        cls, home: Path, *, standalone: bool = False, archived: bool = True
    ) -> dict[str, Any]:
        """The no-loss manifest of a Ragon home: threads, files under ask/ and sessions/, rows.

        Args:
            home: A Ragon home or a person's root.
            standalone: The caller holds the lock and verified that there are no sidecars.
            archived: Whether `files` covers archived rollouts, as every new manifest does.

        Returns:
            dict[str, Any]: `threads` (sorted ids), `files` (relative path -> sha256 or link
            target), `rows` (database/table -> count) and `lines` (index file -> line count).
        """
        files = cls._manifest_files(home, archived=archived)
        rows: dict[str, int] = {}
        threads: list[str] = []
        for path in cls._databases(home):
            with contextlib.closing(cls._open(path, read_only=True, standalone=standalone)) as db:
                for table in cls._tables(db):
                    count = db.execute(f'SELECT COUNT(*) FROM "{table}"').fetchone()[0]
                    rows[f"{path.name}/{table}"] = count
                if path.name == THREADS_DB:
                    threads = sorted(r[0] for r in db.execute("SELECT id FROM threads"))
        # Manifests predate the JSONL parser. Keep their persisted counts compatible.
        lines = {
            name: len(cls._read(home / name).splitlines())
            for name, _ in INDEX_FILES
            if (home / name).exists()
        }
        return {"threads": threads, "files": files, "rows": rows, "lines": lines}

    @classmethod
    def _manifest_files(cls, home: Path, *, archived: bool = True) -> dict[str, str]:
        files: dict[str, str] = {}
        files.update(cls._tree(home, home / "ask"))
        for path in cls._session_paths(home, "*", archived=archived):
            if path.is_file():
                files[path.relative_to(home).as_posix()] = cls._digest(path)
        files.update(cls._tree(home, home / "shell_snapshots"))
        return files

    # ------------------------------------------------------------------ planning

    @classmethod
    def _signal_threads(cls, home: Path) -> dict[str, dict[str, str]]:
        """Every thread whose rollout says a Signal bridge started it: id -> rollout, created."""
        found: dict[str, dict[str, str]] = {}
        for rollout in cls._session_paths(home, "rollout-*.jsonl"):
            meta = cls._session_meta(rollout)
            if meta.get("originator") in SIGNAL_ORIGINATORS and isinstance(meta.get("id"), str):
                found[meta["id"]] = {
                    "rollout": rollout.relative_to(home).as_posix(),
                    "created": str(meta.get("timestamp", ""))[:19],
                }
        return found

    @classmethod
    def _refusal(cls, home: Path, root: Path, thread: str, facts: dict[str, Any]) -> str:
        """Why a named thread does not move (ALREADY when it moved before), or "" when it does."""
        if cls._row(root, thread) and not cls._row(home, thread):
            if not cls._leftovers(home, root, thread):
                return ALREADY
            if thread in facts["keep"] or thread in facts["chat_map"]:
                return PARTLY
            if cls._spawn_edges(home, thread):
                return PARTLY
            return FINISH if cls._left_to_remove(home, root, thread) else PARTLY
        link = home / "ask" / thread
        checks = (
            (lambda: thread in facts["keep"], "named by both bridges"),
            (
                lambda: thread not in facts["signal"],
                "not started by a Signal bridge, or its rollout is missing",
            ),
            (
                lambda: thread in facts["chat_map"],
                "the owner's chat bridges map a chat to it (chat/threads.json)",
            ),
            (lambda: cls._spawn_edges(home, thread) > 0, "it has forks or a parent thread"),
            (lambda: not cls._row(home, thread), "no row in the owner's thread list"),
            (
                lambda: (
                    link.is_symlink() and len(facts["folders"].get(str(link.readlink()), [])) > 1
                ),
                "its Ask folder is shared with another thread",
            ),
        )
        return next((reason for failed, reason in checks if failed()), "")

    @classmethod
    def _leftovers(cls, home: Path, root: Path, thread: str) -> bool:
        """Whether the home still holds anything of a thread whose row is only in the root."""
        row = cls._row(root, thread) or {}
        left = cls._items(home, thread, recorded=str(row.get(ROLLOUT_COLUMN) or ""))
        folder = cls._folder(root, thread)  # its link in the home may be gone already
        return bool(
            left["files"]
            or left["rows"]
            or any(left["lines"].values())
            or (folder and (home / "ask" / folder).exists())
        )

    @classmethod
    def _left_to_remove(cls, home: Path, root: Path, thread: str) -> dict[str, Any] | None:
        """What a stopped removal left in the home, when the root holds every bit of it; else None.

        The thread's row is gone from the home, so the move had verified its copy. The leftovers are
        checked against that copy again: a file, a row or an index line the root does not have,
        or an Ask folder another thread links to, keeps everything where it is.
        """
        row = cls._row(root, thread) or {}
        recorded = str(row.get(ROLLOUT_COLUMN) or "")
        rollout = cls._rollout_rel(root, thread, recorded) if row else ""
        meta = cls._session_meta(root / rollout) if rollout else {}
        if meta.get("id") != thread or meta.get("originator") not in SIGNAL_ORIGINATORS:
            return None
        item = cls._items(home, thread, recorded=recorded)
        folder = item["folder"] or cls._folder(root, thread)
        files = dict(item["files"])
        ask = home / "ask" / folder
        if folder and set(cls._ask_folders(home).get(folder, [])) - {thread}:
            return None
        if folder and ask.is_dir() and not ask.is_symlink():  # its link may be gone already
            files.update(cls._tree(home, ask))
        cls._check_rollout_targets({thread: {"files": files}}, home, root)
        for rel, digest in files.items():
            copy = root / rel
            if not (copy.is_symlink() or copy.is_file()) or cls._digest(copy) != digest:
                return None
        left = {"files": files, "folder": folder}
        if not cls._rows_in_root(home, root, thread, left):
            return None
        for name, key in INDEX_FILES:
            mine = cls._index_lines(cls._read(home / name), key, thread)[0]
            if set(mine) - set(cls._lines(cls._read(root / name))):
                return None
        return left

    @classmethod
    def _rows_in_root(cls, home: Path, root: Path, thread: str, left: dict[str, Any]) -> bool:
        """Whether the root has each of the thread's rows that the home still has."""
        for path in cls._databases(home):
            with contextlib.closing(cls._open(path, read_only=True)) as src:
                keys = cls._thread_tables(src)
            for key in keys:
                mine = collections.Counter(cls._rows_at(path, key, thread, root, left))
                if mine - collections.Counter(
                    cls._rows_at(root / path.name, key, thread, root, left)
                ):
                    return False
        return True

    @classmethod
    def _rows_at(
        cls, path: Path, key: tuple[str, str], thread: str, root: Path, item: dict[str, Any]
    ) -> list[tuple[Any, ...]]:
        """The thread's rows of one table as they go into the root; none without that database."""
        if not path.exists():
            return []
        with contextlib.closing(cls._open(path, read_only=True)) as db:
            return cls._table_rows(db, key, thread, root, item)[1]

    @classmethod
    def _uncertain(cls, facts: dict[str, Any], thread: str, reason: str) -> dict[str, str]:
        created = facts["signal"].get(thread, {}).get("created", "")
        return {"id": thread, "reason": reason, "created": created}

    @classmethod
    def _ask_folders(cls, home: Path) -> dict[str, list[str]]:
        """Ask folder name -> the thread links that point at it."""
        base = home / "ask"
        users: dict[str, list[str]] = {}
        links = [p for p in base.iterdir() if p.is_symlink()] if base.is_dir() else []
        for link in links:
            users.setdefault(str(link.readlink()), []).append(link.name)
        return users

    @classmethod
    def _spawn_edges(cls, home: Path, thread: str) -> int:
        path = home / THREADS_DB
        if not path.exists():
            return 0
        with contextlib.closing(cls._open(path, read_only=True)) as db:
            if EDGES_TABLE not in cls._tables(db):
                return 0
            query = (
                f"SELECT COUNT(*) FROM {EDGES_TABLE} WHERE parent_thread_id=? OR child_thread_id=?"
            )
            return int(db.execute(query, (thread, thread)).fetchone()[0])

    @classmethod
    def _row(cls, home: Path, thread: str) -> dict[str, Any] | None:
        """The thread's row in the home's thread list."""
        path = home / THREADS_DB
        if not path.exists():
            return None
        with contextlib.closing(cls._open(path, read_only=True)) as db:
            db.row_factory = sqlite3.Row
            row = db.execute("SELECT * FROM threads WHERE id=?", (thread,)).fetchone()
            return dict(row) if row else None

    # ------------------------------------------------------------------ moving

    @classmethod
    def _items(cls, home: Path, thread: str, *, recorded: str = "") -> dict[str, Any]:
        """What belongs to one thread in a home: files (path -> digest), rows and index lines."""
        row = cls._row(home, thread) or {}
        files: dict[str, str] = {}
        rollout = cls._rollout_rel(home, thread, str(row.get(ROLLOUT_COLUMN) or recorded))
        if rollout:
            files[rollout] = cls._digest(home / rollout)
        folder = cls._folder(home, thread)
        if folder:
            files[f"ask/{thread}"] = LINK + folder
            files.update(cls._tree(home, home / "ask" / folder))
        snapshots = home / "shell_snapshots"
        for path in sorted(snapshots.glob(f"{thread}.*")) if snapshots.is_dir() else []:
            files[path.relative_to(home).as_posix()] = cls._digest(path)
        lines = {
            name: len(cls._index_lines(cls._read(home / name), key, thread)[0])
            for name, key in INDEX_FILES
            if (home / name).exists()
        }
        return {"files": files, "folder": folder, "rows": cls._rows(home, thread), "lines": lines}

    @classmethod
    def _folder(cls, home: Path, thread: str) -> str:
        """The name of the thread's Ask folder when `ask/<thread>` links to one inside `ask/`."""
        link = home / "ask" / thread
        if not link.is_symlink():
            return ""
        folder = str(link.readlink())
        target = home / "ask" / folder
        inside = target.is_dir() and target.parent.resolve() == (home / "ask").resolve()
        return folder if inside else ""

    @classmethod
    def _rows(cls, home: Path, thread: str) -> dict[str, int]:
        """database/table -> the number of the thread's rows there (tables without any left out)."""
        rows: dict[str, int] = {}
        for path in cls._databases(home):
            with contextlib.closing(cls._open(path, read_only=True)) as db:
                for table, column in cls._thread_tables(db):
                    query = f'SELECT COUNT(*) FROM "{table}" WHERE "{column}"=?'
                    count = db.execute(query, (thread,)).fetchone()[0]
                    rows.update({f"{path.name}/{table}": count} if count else {})
        return rows

    @classmethod
    def _rollout_rel(cls, home: Path, thread: str, recorded: str) -> str:
        """The rollout's path relative to the home, from the recorded path's part in it."""
        normalized = recorded.replace("\\", "/")
        for folder in ROLLOUT_FOLDERS:
            if f"/{folder}/" in normalized:
                rel = f"{folder}/" + normalized.rsplit(f"/{folder}/", 1)[1]
                if cls._checked_rollout_path(home, rel).is_file():
                    return rel
        found = next(cls._session_paths(home, f"rollout-*-{thread}.jsonl"), None)
        return found.relative_to(home).as_posix() if found else ""

    @classmethod
    def _session_paths(cls, home: Path, pattern: str, *, archived: bool = True) -> Iterator[Path]:
        """Yield checked paths from the rollout folders in manifest order."""
        for name in ROLLOUT_FOLDERS if archived else ROLLOUT_FOLDERS[:1]:
            folder = cls._checked_rollout_path(home, name)
            for path in sorted(folder.rglob(pattern)):
                yield cls._checked_rollout_path(home, path.relative_to(home).as_posix())

    @classmethod
    def _checked_rollout_path(cls, home: Path, rel: str) -> Path:
        """Return a move path with no traversal or filesystem redirection below its base."""
        relative = Path(rel)
        message = "rollout path or account directory leaves or redirects within the account's root"
        if relative.anchor or PARENT_SEGMENT in relative.parts:
            raise AccountsError(message)
        path = home / relative
        try:
            redirected = path.resolve() != home.resolve() / relative
        except (OSError, RuntimeError, ValueError) as error:
            raise AccountsError(message) from error
        if redirected:
            raise AccountsError(message)
        return path

    @classmethod
    def _check_rollout_targets(cls, items: dict[str, dict[str, Any]], *homes: Path) -> None:
        """Check each rollout path where it will be copied, restored, or removed."""
        rollouts = {rel.replace("\\", "/") for item in items.values() for rel in item["files"]}
        for home, rel in itertools.product(homes, sorted(rollouts)):
            if rel.startswith(ROLLOUT_PREFIXES):
                cls._checked_rollout_path(home, rel)

    @classmethod
    def _copy(cls, home: Path, root: Path, thread: str, item: dict[str, Any]) -> None:
        """Copies one thread's files, rows and index lines into the root (idempotent)."""
        if item["folder"]:  # the whole folder, so empty folders inside it come along too
            source = home / "ask" / item["folder"]
            shutil.copytree(
                source, root / "ask" / item["folder"], symlinks=True, dirs_exist_ok=True
            )
        for rel in item["files"]:
            cls._put(home / rel, root / rel)
        for path in cls._databases(home):
            cls._copy_rows(path, root / path.name, thread, root, item)
        for name, key in INDEX_FILES:
            if (home / name).exists():
                mine, _ = cls._index_lines(cls._read(home / name), key, thread)
                present = cls._lines(cls._read(root / name))
                missing = [line for line in mine if line not in present]
                if missing:
                    cls._write_private(
                        root / name, "".join(f"{line}\n" for line in present + missing)
                    )

    @classmethod
    def _copy_rows(
        cls, source: Path, target: Path, thread: str, root: Path, item: dict[str, Any]
    ) -> None:
        """Copies a thread's rows of one database, creating the root's database from the schema."""
        if not target.exists():
            cls._create_like(source, target)
        with (
            contextlib.closing(cls._open(source, read_only=True)) as src,
            contextlib.closing(cls._open(target)) as dst,
        ):
            cls._same_schema(src, dst, source.name)
            with dst:
                for table, column in cls._thread_tables(src):
                    dst.execute(f'DELETE FROM "{table}" WHERE "{column}"=?', (thread,))
                    names, rows = cls._table_rows(src, (table, column), thread, root, item)
                    columns = ",".join(f'"{n}"' for n in names)
                    marks = ",".join("?" for _ in names)
                    dst.executemany(f'INSERT INTO "{table}" ({columns}) VALUES ({marks})', rows)

    @classmethod
    def _table_rows(
        cls,
        src: sqlite3.Connection,
        key: tuple[str, str],
        thread: str,
        root: Path,
        item: dict[str, Any],
    ) -> tuple[list[str], list[tuple[Any, ...]]]:
        """(columns, rows) of a thread's rows in one table, as they go into the root."""
        table, column = key
        cursor = src.execute(f'SELECT * FROM "{table}" WHERE "{column}"=?', (thread,))
        names = [d[0] for d in cursor.description]
        rows = [cls._rehomed(table, names, r, root, item) for r in cursor]
        if table == LOGS_TABLE and ID_COLUMN in names:  # the root numbers its own log lines
            at = names.index(ID_COLUMN)
            rows = [r[:at] + r[at + 1 :] for r in rows]
            names.remove(ID_COLUMN)
        return names, rows

    @classmethod
    def _rehomed(
        cls, table: str, names: list[str], row: tuple[Any, ...], root: Path, item: dict[str, Any]
    ) -> tuple[Any, ...]:
        """A `threads` row with its rollout path and Ask folder pointing into the root."""
        values = list(row)
        if table != THREADS_TABLE:
            return tuple(values)
        rollout = next((rel for rel in item["files"] if rel.startswith(ROLLOUT_PREFIXES)), "")
        if ROLLOUT_COLUMN in names and rollout:
            values[names.index(ROLLOUT_COLUMN)] = str(root / rollout)
        folder = item["folder"]
        if (
            CWD_COLUMN in names
            and folder
            and str(values[names.index(CWD_COLUMN)]).replace("\\", "/").endswith("/ask/" + folder)
        ):
            values[names.index(CWD_COLUMN)] = str(root / "ask" / folder)
        return tuple(values)

    @classmethod
    def _verify_copies(cls, root: Path, items: dict[str, dict[str, Any]]) -> None:
        """Checks every copied file byte for byte and every thread's rows and index lines."""
        for thread, item in items.items():
            for rel, digest in item["files"].items():
                if cls._digest(root / rel) != digest:
                    raise AccountsError(f"{rel} differs in the copy")
            copied = cls._items(root, thread)
            if copied["rows"] != item["rows"]:
                raise AccountsError(
                    f"thread {thread}: rows {copied['rows']}, {item['rows']} expected"
                )
            if any(copied["lines"].get(name, 0) != n for name, n in item["lines"].items()):
                raise AccountsError(f"thread {thread}: index lines differ in the copy")

    @classmethod
    def _remove(cls, home: Path, items: dict[str, dict[str, Any]]) -> None:
        """Removes the moved threads from the owner's home: rows, index lines, then files."""
        cls._delete_rows(home, list(items))
        for name, _ in INDEX_FILES:
            if (home / name).exists():
                cls._remove_from(home / name, list(items))
        cls._unlink(home, items)

    @classmethod
    def _remove_from(cls, path: Path, threads: list[str]) -> None:
        """Removes the threads' rows from one database, or their lines from one index file."""
        if path.name in DATABASES:
            with contextlib.closing(cls._open(path)) as db, db:
                for (table, column), thread in itertools.product(cls._thread_tables(db), threads):
                    db.execute(f'DELETE FROM "{table}" WHERE "{column}"=?', (thread,))
            return
        text = cls._lines(cls._read(path))
        for thread in threads:
            text = cls._index_lines("\n".join(text), dict(INDEX_FILES)[path.name], thread)[1]
        cls._write_private(path, "".join(f"{line}\n" for line in text))

    @classmethod
    def _verify_after(
        cls, before: dict[str, Any], after: dict[str, Any], items: dict[str, dict[str, Any]]
    ) -> None:
        """Checks that the owner's home lost exactly the moved items and the root gained them."""
        moved = {rel for item in items.values() for rel in item["files"]}
        home_after = after["home"]["files"]
        for rel, digest in before["home"]["files"].items():
            if rel in moved and rel in home_after:
                raise AccountsError(f"{rel} is still in the owner's home")
            if rel not in moved and home_after.get(rel) != digest:
                raise AccountsError(f"{rel} changed in the owner's home")
        missing = sorted(moved - set(after["root"]["files"]))
        if missing:
            raise AccountsError(f"{missing[0]} is missing from the root")
        if after["home"]["threads"] != sorted(set(before["home"]["threads"]) - set(items)):
            raise AccountsError(
                "the owner's thread list is not the old one minus the moved threads"
            )
        for key, count in before["home"]["rows"].items():
            expected = count - sum(item["rows"].get(key, 0) for item in items.values())
            if after["home"]["rows"].get(key) != expected:
                raise AccountsError(
                    f"{key}: {after['home']['rows'].get(key)} rows, {expected} expected"
                )

    # ------------------------------------------------------------------ backup and restore

    @classmethod
    def _backup(cls, home: Path, backup: Path, items: dict[str, dict[str, Any]]) -> None:
        """Backs up every database and index file of the home and every file that will move."""
        made = cls._to_be_made(backup.parent)
        backup.mkdir(mode=PRIVATE_DIR, parents=True, exist_ok=False)
        for path in cls._databases(home):
            shutil.copy2(path, backup / path.name)
        for name, _ in INDEX_FILES:
            if (home / name).exists():
                shutil.copy2(home / name, backup / name)
        for rel in {rel for item in items.values() for rel in item["files"]}:
            cls._put(home / rel, backup / "files" / rel)
        for path in [backup, *backup.rglob("*")]:
            if not path.is_symlink():
                path.chmod(PRIVATE_DIR if path.is_dir() else PRIVATE_FILE)
                if path.is_file():
                    cls._sync(path)  # on the disk before the originals go
        # So are the names: every folder of the backup, then the ones that lead to it.
        folders = [p for p in backup.rglob("*") if p.is_dir() and not p.is_symlink()]
        for folder in [*sorted(folders, key=lambda p: len(p.parts), reverse=True), backup, *made]:
            cls._sync(folder)

    @classmethod
    def _restore(
        cls,
        home: Path,
        root: Path,
        backup: Path,
        items: dict[str, dict[str, Any]],
    ) -> None:
        """Puts what the backup holds into a stage of the home; takes the copy out of the root's."""
        for name in (*DATABASES, *dict(INDEX_FILES)):
            if (backup / name).exists():
                shutil.copy2(backup / name, home / name)
        for rel in {rel for item in items.values() for rel in item["files"]}:
            saved = backup / "files" / rel
            if saved.is_symlink() or saved.exists():
                cls._put(saved, home / rel)
        cls._remove_copy(root, items)

    @classmethod
    def _remove_copy(cls, root: Path, items: dict[str, dict[str, Any]]) -> None:
        """Removes the moved threads' files, rows and index lines from a root, or its stage."""
        cls._unlink(root, items)
        cls._delete_rows(root, list(items))
        cls._remove_index_lines(root, list(items))

    @classmethod
    def _remove_index_lines(cls, root: Path, threads: list[str]) -> None:
        """Takes the copied index lines out of the root; a file with nothing else goes too."""
        for name, key in INDEX_FILES:
            text = cls._read(root / name)
            if any(cls._index_lines(text, key, thread)[0] for thread in threads):
                cls._remove_from(root / name, threads)
                if not cls._read(root / name):
                    (root / name).unlink()

    # ------------------------------------------------------------------ helpers

    @classmethod
    def _refuse_open(cls, *homes: Path) -> None:
        """Refuses a linked store, or while a process (an app-server) holds a database open."""
        cls._refuse_links(*homes)
        wanted = {str((home / name).resolve()) for home in homes for name in DATABASES}
        existing = sorted(path for path in wanted if Path(path).exists())
        if PROC_FDS.is_dir():
            holders = [
                fd_dir.parent.name
                for fd_dir in Path("/proc").glob("[0-9]*/fd")
                if wanted & cls._open_files(fd_dir)
            ]
        elif cls._is_windows():
            holders = cls._windows_holders(existing)
        else:
            holders = cls._lsof_holders(existing)
        if holders:
            raise AccountsError(
                f"process {holders[0]} has a Ragon database of these homes open: stop it first"
            )

    @classmethod
    def _refuse_links(cls, *homes: Path) -> None:
        """Refuses a link in place of a database or an index file.

        Its digest is only its target, so an edit through it is not seen, and putting a file back
        would replace the link.
        """
        sidecars = [name + suffix for name in DATABASES for suffix in SIDECARS]
        for home, name in itertools.product(homes, (*DATABASES, *sidecars, *dict(INDEX_FILES))):
            if (home / name).is_symlink():
                raise AccountsError(f"{home / name} is a link: put the file itself there first")

    @classmethod
    def _is_windows(cls) -> bool:
        """Whether open-database checks should use Windows kernel share-mode probes."""
        return os.name == WINDOWS_OS_NAME

    @classmethod
    def _windows_holders(cls, paths: list[str]) -> list[str]:
        """The holder PIDs (or `'unknown'`) for paths with active Windows handles; fails closed."""
        locked = [path for path in paths if cls._windows_path_is_open(path)]
        if not locked:
            return []
        return cls._rm_holder_pids(locked) or ["unknown"]

    @classmethod
    def _windows_path_is_open(cls, path: str) -> bool:
        """True when an exclusive-share `CreateFileW` open hits a sharing/lock violation."""
        from ctypes import wintypes

        win_dll = ctypes.WinDLL  # type: ignore[attr-defined]
        k32: ctypes.CDLL = win_dll("kernel32", use_last_error=True)
        k32.CreateFileW.argtypes = [
            wintypes.LPCWSTR,
            wintypes.DWORD,
            wintypes.DWORD,
            ctypes.c_void_p,
            wintypes.DWORD,
            wintypes.DWORD,
            wintypes.HANDLE,
        ]
        k32.CreateFileW.restype = wintypes.HANDLE
        k32.CloseHandle.argtypes = [wintypes.HANDLE]
        k32.CloseHandle.restype = wintypes.BOOL
        handle = k32.CreateFileW(
            path,
            WIN_GENERIC_READ,
            WIN_SHARE_NONE,
            None,
            WIN_OPEN_EXISTING,
            WIN_ATTR_NORMAL,
            None,
        )
        invalid = ctypes.c_void_p(-1).value
        if handle and handle != invalid:
            k32.CloseHandle(handle)
            return False
        last_err = ctypes.get_last_error  # type: ignore[attr-defined]
        err = int(last_err())
        if err in (WIN_ERROR_FILE_NOT_FOUND, WIN_ERROR_PATH_NOT_FOUND):
            return False
        if err in (WIN_ERROR_SHARING_VIOLATION, WIN_ERROR_LOCK_VIOLATION):
            return True
        raise AccountsError(f"cannot check for open databases: CreateFileW error {err}")

    @classmethod
    def _rm_holder_pids(cls, paths: list[str]) -> list[str]:
        """Queries Windows Restart Manager for PIDs holding any of `paths` open."""
        from ctypes import wintypes

        class _RmUniqueProcess(ctypes.Structure):
            _fields_ = [
                ("dwProcessId", wintypes.DWORD),
                ("dwLowDateTime", wintypes.DWORD),
                ("dwHighDateTime", wintypes.DWORD),
            ]

        class _RmProcessInfo(ctypes.Structure):
            _fields_ = [
                ("Process", _RmUniqueProcess),
                ("strAppName", wintypes.WCHAR * RM_CCH_APP_NAME),
                ("strServiceShortName", wintypes.WCHAR * RM_CCH_SVC_NAME),
                ("ApplicationType", ctypes.c_int),
                ("AppStatus", wintypes.ULONG),
                ("TSSessionId", wintypes.DWORD),
                ("bRestartable", wintypes.BOOL),
            ]

        try:
            win_dll = ctypes.WinDLL  # type: ignore[attr-defined]
            rm: ctypes.CDLL = win_dll("rstrtmgr")
        except OSError:
            return []
        session = wintypes.DWORD(0)
        key = ctypes.create_unicode_buffer(RM_SESSION_KEY_CHARS)
        if rm.RmStartSession(ctypes.byref(session), wintypes.DWORD(0), key) != 0:
            return []
        try:
            arr = (wintypes.LPCWSTR * len(paths))(*paths)
            if rm.RmRegisterResources(session, len(paths), arr, 0, None, 0, None) != 0:
                return []
            needed = wintypes.UINT(0)
            count = wintypes.UINT(0)
            reasons = wintypes.DWORD(0)
            rc = rm.RmGetList(
                session, ctypes.byref(needed), ctypes.byref(count), None, ctypes.byref(reasons)
            )
            if rc != RM_ERROR_MORE_DATA or needed.value == 0:
                return []
            count = wintypes.UINT(needed.value)
            infos = (_RmProcessInfo * count.value)()
            rc = rm.RmGetList(
                session, ctypes.byref(needed), ctypes.byref(count), infos, ctypes.byref(reasons)
            )
            if rc != 0:
                return []
            return [
                str(infos[idx].Process.dwProcessId)
                for idx in range(count.value)
                if infos[idx].Process.dwProcessId
            ]
        finally:
            rm.RmEndSession(session)

    @classmethod
    def _lsof_holders(cls, paths: list[str]) -> list[str]:
        """The pids `lsof` names as holding one of the paths (no /proc, as on macOS); fails closed.

        Raises:
            AccountsError: No `lsof`, or it failed or answered in a way that is not understood.
        """
        if not paths:
            return []
        lsof = cls._lsof()
        if lsof is None:
            raise AccountsError("cannot check for open databases: no /proc and no lsof")
        try:
            done = subprocess.run(
                [lsof, "-F", "pn", "--", *paths],
                capture_output=True,
                text=True,
                timeout=LSOF_TIMEOUT_S,
                check=False,
            )
        except (OSError, subprocess.SubprocessError) as error:
            raise AccountsError(
                f"cannot check for open databases: lsof failed ({error})"
            ) from error
        holders = [line[1:] for line in done.stdout.splitlines() if line.startswith("p")]
        if holders:
            return holders
        if done.returncode in (0, 1) and not done.stdout.strip() and not done.stderr.strip():
            return []
        detail = (done.stderr or done.stdout).strip()[:200]
        raise AccountsError(
            f"cannot check for open databases: lsof exited {done.returncode} ({detail})"
        )

    @classmethod
    def _lsof(cls) -> str | None:
        """The `lsof` binary: macOS's fixed path first (launchd's PATH may lack /usr/sbin)."""
        return LSOF if Path(LSOF).is_file() else shutil.which("lsof")

    @classmethod
    def _open_files(cls, fd_dir: Path) -> set[str]:
        """The paths a process holds open (those still readable; fds come and go meanwhile)."""
        try:
            fds = list(fd_dir.iterdir())
        except OSError:
            return set()
        found: set[str] = set()
        for fd in fds:
            with contextlib.suppress(OSError):
                found.add(str(fd.readlink()))
        return found

    @classmethod
    def _unlink(cls, home: Path, items: dict[str, dict[str, Any]]) -> None:
        """Removes the items' files (and Ask folders) from a home."""
        for item in items.values():
            for rel in item["files"]:
                path = home / rel
                if path.is_symlink() or path.is_file():
                    path.unlink()
            if item["folder"]:
                shutil.rmtree(home / "ask" / item["folder"], ignore_errors=True)

    @classmethod
    def _delete_rows(cls, home: Path, threads: list[str]) -> None:
        """Deletes the threads' rows from every database of a home, one transaction each."""
        for path in cls._databases(home):
            cls._remove_from(path, threads)

    @classmethod
    def _create_like(cls, source: Path, target: Path) -> None:
        """A new database with the source's schema and its applied migrations, and no other rows."""
        target.parent.mkdir(mode=PRIVATE_DIR, parents=True, exist_ok=True)
        # A folder of this call's own: a cut leaves no half made database under the real name.
        with tempfile.TemporaryDirectory(dir=target.parent, prefix=f".{target.name}.") as folder:
            temporary = Path(folder) / target.name
            cls._copy_schema(source, temporary)
            temporary.chmod(PRIVATE_FILE)
            cls._sync(temporary)
            temporary.replace(target)

    @classmethod
    def _copy_schema(cls, source: Path, target: Path) -> None:
        with (
            contextlib.closing(cls._open(source, read_only=True)) as src,
            contextlib.closing(sqlite3.connect(target)) as db,
            db,
        ):
            query = "SELECT name, sql FROM sqlite_master WHERE sql IS NOT NULL ORDER BY type='table' DESC"
            for name, sql in src.execute(query):
                if not name.startswith("sqlite_"):
                    db.execute(sql)
            if MIGRATIONS_TABLE in cls._tables(src):
                cursor = src.execute(f"SELECT * FROM {MIGRATIONS_TABLE}")
                marks = ",".join("?" for _ in cursor.description)
                db.executemany(
                    f"INSERT INTO {MIGRATIONS_TABLE} VALUES ({marks})", cursor.fetchall()
                )

    @classmethod
    def _same_schema(cls, src: sqlite3.Connection, dst: sqlite3.Connection, name: str) -> None:
        query = f"SELECT version FROM {MIGRATIONS_TABLE} ORDER BY version"
        mine = [r[0] for r in src.execute(query)] if MIGRATIONS_TABLE in cls._tables(src) else []
        theirs = [r[0] for r in dst.execute(query)] if MIGRATIONS_TABLE in cls._tables(dst) else []
        if mine != theirs:
            raise AccountsError(f"{name} in the root is at another schema version than the owner's")

    @classmethod
    def _databases(cls, home: Path) -> list[Path]:
        return [home / name for name in DATABASES if (home / name).exists()]

    @classmethod
    def _tables(cls, db: sqlite3.Connection) -> list[str]:
        query = "SELECT name FROM sqlite_master WHERE type='table' AND name NOT LIKE 'sqlite_%'"
        return [r[0] for r in db.execute(query)]

    @classmethod
    def _thread_tables(cls, db: sqlite3.Connection) -> list[tuple[str, str]]:
        """(table, column) for every table keyed by a thread: `threads.id` and every `thread_id`."""
        found: list[tuple[str, str]] = []
        for table in cls._tables(db):
            columns = [r[1] for r in db.execute(f'PRAGMA table_info("{table}")')]
            if table == THREADS_TABLE and ID_COLUMN in columns:
                found.append((table, ID_COLUMN))
            elif THREAD_COLUMN in columns:
                found.append((table, THREAD_COLUMN))
        return found

    @classmethod
    def _open(
        cls, path: Path, *, read_only: bool = False, standalone: bool = False
    ) -> sqlite3.Connection:
        if read_only:
            query = "immutable=1" if standalone else "mode=ro"
            return sqlite3.connect(f"{path.resolve().as_uri()}?{query}", uri=True)
        return sqlite3.connect(path)

    @classmethod
    def _lines(cls, text: str) -> list[str]:
        """The lines of a JSONL index, which only a newline ends.

        `splitlines` also splits at U+2028, U+2029 and U+0085, which a JSON string may hold
        unescaped.
        """
        return text.removesuffix("\n").split("\n") if text else []

    @classmethod
    def _index_lines(cls, text: str, key: str, thread: str) -> tuple[list[str], list[str]]:
        """(the lines of a JSONL index that belong to the thread, the other lines)."""
        mine: list[str] = []
        rest: list[str] = []
        for line in cls._lines(text):
            try:
                owner = json.loads(line).get(key)
            except (ValueError, AttributeError):
                owner = None
            (mine if owner == thread else rest).append(line)
        return mine, rest

    @classmethod
    def _session_meta(cls, rollout: Path) -> dict[str, Any]:
        try:
            with rollout.open(encoding="utf-8") as handle:
                first = json.loads(handle.readline() or "{}")
        except (OSError, ValueError):
            return {}
        payload = first.get("payload") if first.get("type") == SESSION_META else None
        return payload if isinstance(payload, dict) else {}

    @classmethod
    def _config_without_projects(cls, path: Path) -> str:
        """The owner's config.toml without its `[projects.…]` tables (the owner's folders)."""
        kept: list[str] = []
        skipping = False
        for line in cls._read(path).splitlines():
            stripped = line.strip()
            if stripped.startswith("["):
                skipping = stripped.startswith(PROJECT_TABLES)
            if not skipping:
                kept.append(line)
        return "\n".join(kept).rstrip("\n") + "\n"

    @classmethod
    def _tree(cls, home: Path, base: Path) -> dict[str, str]:
        """Relative path -> digest of every file and link under a folder of the home."""
        paths = sorted(base.rglob("*")) if base.is_dir() else []
        return {
            p.relative_to(home).as_posix(): cls._digest(p)
            for p in paths
            if p.is_symlink() or p.is_file()
        }

    @classmethod
    def _digest(cls, path: Path) -> str:
        """A link's target (`-> target`), a file's sha256, or "" when neither exists."""
        if path.is_symlink():
            return LINK + str(path.readlink())
        if not path.is_file():
            return ""
        digest = hashlib.sha256()
        with path.open("rb") as handle:
            for block in iter(lambda: handle.read(1 << 20), b""):
                digest.update(block)
        return digest.hexdigest()

    @classmethod
    def _put(cls, source: Path, target: Path) -> None:
        """Copies a file or a link (as a link), replacing what the target held."""
        target.parent.mkdir(mode=PRIVATE_DIR, parents=True, exist_ok=True)
        if target.is_symlink() or target.is_file():
            target.unlink()
        if source.is_symlink():
            target.symlink_to(source.readlink(), target_is_directory=source.is_dir())
        else:
            shutil.copy2(source, target)

    @classmethod
    def _read(cls, path: Path) -> str:
        return path.read_text(encoding="utf-8") if path.exists() else ""

    @classmethod
    def _write_private(cls, path: Path, text: str) -> None:
        made = cls._to_be_made(path.parent)
        path.parent.mkdir(mode=PRIVATE_DIR, parents=True, exist_ok=True)
        descriptor, name = tempfile.mkstemp(dir=path.parent)
        temporary = Path(name)
        try:
            with os.fdopen(descriptor, "w", encoding="utf-8") as stream:
                stream.write(text)
                stream.flush()
                if not cls._is_windows():
                    os.fchmod(stream.fileno(), PRIVATE_FILE)
                os.fsync(stream.fileno())
            temporary.replace(path)
        finally:
            temporary.unlink(missing_ok=True)
        for folder in made:  # the new name, and the folders made for it
            cls._sync(folder)

    @classmethod
    def _to_be_made(cls, folder: Path) -> list[Path]:
        """`folder`, and above it each one to sync once it is made: up to the first that exists."""
        found = [folder]
        while not found[-1].exists() and found[-1].parent != found[-1]:
            found.append(found[-1].parent)
        return found

    @classmethod
    def _sync(cls, path: Path) -> None:
        if not path.is_dir():
            with path.open("r+b") as stream:
                os.fsync(stream.fileno())
            return
        if cls._is_windows():  # a folder cannot be opened there
            return
        descriptor = os.open(path, os.O_RDONLY)
        try:
            os.fsync(descriptor)
        finally:
            os.close(descriptor)

    @classmethod
    def owned_by_root(cls, top: Path) -> frozenset[str]:
        """Every path under `top`, itself included, that root owns (links are not followed).

        Args:
            top: A folder or a file.

        Returns:
            frozenset[str]: The paths, empty when `top` is missing.
        """
        found: set[str] = set()
        for path in cls._walk(top):
            with contextlib.suppress(OSError):
                if cls._owner(path)[0] == 0:
                    found.add(str(path))
        return frozenset(found)

    @classmethod
    def hand_back(cls, top: Path, before: frozenset[str] = frozenset()) -> list[str]:
        """Gives what a run as root wrote under `top` back to the owner of the folder it is in.

        A further account's home is `0700` and belongs to its own Unix user, so the move reaches it
        only as root, and every file it writes would stay root's: that account's `ragon web` could
        not open them. Each root-owned path under `top` that root did not own before (`before`),
        and each root-owned folder this run made above it, goes to the owner of the nearest folder
        at or above `top` that root does not own. With no such folder nothing changes, and nothing
        changes unless this process is root. Links are changed themselves, never followed.

        Args:
            top: The account's home, the owner's home, the backup folder or the manifest.
            before: `owned_by_root(top)` taken before the run.

        Returns:
            list[str]: The paths whose owner changed.
        """
        if not hasattr(os, "geteuid") or os.geteuid() != 0:
            return []
        anchor = top
        while anchor != anchor.parent and (not anchor.exists() or cls._owner(anchor)[0] == 0):
            anchor = anchor.parent
        if not anchor.exists() or cls._owner(anchor)[0] == 0:
            return []
        uid, gid = cls._owner(anchor)
        made_above = [p for p in top.parents if p != anchor and p.is_relative_to(anchor)]
        changed: list[str] = []
        for path in itertools.chain(made_above, cls._walk(top)):
            if str(path) in before:
                continue
            with contextlib.suppress(FileNotFoundError):
                if cls._owner(path)[0] == 0:
                    os.chown(path, uid, gid, follow_symlinks=False)
                    changed.append(str(path))
        return changed

    @classmethod
    def _walk(cls, top: Path) -> list[Path]:
        """`top` and everything under it, without entering linked folders."""
        if not top.exists() and not top.is_symlink():
            return []
        paths = [top]
        if top.is_dir() and not top.is_symlink():
            for folder, folders, files in os.walk(top, followlinks=False):
                paths.extend(Path(folder) / name for name in [*folders, *files])
        return paths

    @classmethod
    def _owner(cls, path: Path) -> tuple[int, int]:
        status = path.lstat()
        return status.st_uid, status.st_gid

    @classmethod
    def stamp(cls) -> str:
        """A UTC stamp for backup folder names.

        Returns:
            str: `YYYYMMDDTHHMMSSZ`.
        """
        return datetime.datetime.now(datetime.UTC).strftime("%Y%m%dT%H%M%SZ")
