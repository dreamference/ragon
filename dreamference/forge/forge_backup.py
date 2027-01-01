"""Nightly backups of the forge of record, their restore, and the restore check.

The spec: specs/DREAMFERENCE_RAGON_FORGEJO.md §6.

A backup set is a folder `forge-<UTC time>` holding Forgejo's own dump (`forgejo dump`: the
database as SQL, the data folder, the repositories), a manifest of every repository's refs, the
forge's secrets (0600: the accounts' passwords and tokens, the repository settings) and a
`git bundle --all` of each repository. The forge of record keeps only the latest set; it sends
each set to one paired node or a local backup folder. The destination keeps seven daily
and four weekly sets, bundles in the latest only. Private repositories are
in the dump: that is the only way they leave the forge of record, and only to the owner's nodes.

A restore rebuilds the SQLite database from the dump's SQL, puts the data folder and the
repositories in place, keeps the secrets, and compares every ref with the manifest. It never
deletes the data folder it replaces: that is moved aside.
"""

import json
import os
import plistlib
import re
import shutil
import sqlite3
import subprocess
import tarfile
import tempfile
import time
import uuid
import zlib
from collections.abc import Iterator
from contextlib import AbstractContextManager, closing, contextmanager, suppress
from pathlib import Path, PurePosixPath
from platform import system
from typing import IO, Any, Final

from dreamference.config.file_lock import FileLock
from dreamference.forge.forge_anonymity import DENYLIST, ForgeAnonymity
from dreamference.forge.forge_app_ini import APP_INI_RELATIVE, DATABASE_RELATIVE, ForgeAppIni
from dreamference.forge.forge_container import ForgeContainer
from dreamference.forge.forge_disk import ForgeDisk
from dreamference.forge.forge_settings import (
    DAILY_KEPT,
    ROLE_RECORD,
    WEEKLY_KEPT,
    ForgeSettings,
)
from dreamference.forge.forge_state_error import ForgeStateError
from dreamference.forge.forge_storage import ForgeStorage

SET_NAME: Final[re.Pattern] = re.compile(r"forge-\d{8}-\d{6}")
DARWIN: Final[str] = "Darwin"
MAC_BACKUP_ARG_COUNT: Final[int] = 4
MAC_BACKUP_DAEMON: Final[Path] = Path(
    "/Library/LaunchDaemons/ai.dreamference.ragon-forge-backup.plist"
)
# Where a restore and its check unpack, beside the data folder.
LOCAL_SCRATCH: Final[tuple[str, ...]] = ("forge-restore-", "forge-check-")
RECEIVE_SCRATCH: Final[str] = ".receiving-"
FOLDER_SCRATCH: Final[str] = ".forge-backup-"
SCRATCH_STALE_S: Final[int] = 86400
SECRET_FILES: Final[tuple] = (
    "owner-password",
    "admin-password",
    "admin-token",
    "mirror-token",
    "repositories.json",
    "github-mirror.json",
)
FOLDER_DESTINATION: Final[str] = "folder"
NODE_DESTINATION: Final[str] = "node"
BACKUP_DESTINATION: Final[str] = "backup-destination"
# The chosen folder's marker, and the setting that holds the same id.
FOLDER_MARKER: Final[str] = ".ragon-forge-backup-id"
BACKUP_FOLDER_ID: Final[str] = "backup-folder-id"
# Held in the chosen folder by whichever node publishes a set, prunes or takes the folder over.
FOLDER_LOCK: Final[str] = ".ragon-forge-backup.lock"
FOLDER_UNAVAILABLE: Final[str] = (
    "The forge backup folder is unavailable (unmounted or replaced). Mount it again, or set a "
    "folder with `ragon-admin forge on --backup-dir PATH`."
)
NO_DESTINATION: Final[str] = (
    "No backup destination is configured: the backup stays on the forge's own disk and does not "
    "protect against a disk failure. Pair a node, or set a folder on another disk with "
    "`ragon-admin forge on --backup-dir PATH`."
)
SAME_DISK: Final[str] = (
    "The backup folder is on the same disk as the forge, or no other disk could be made out. It does "
    "not protect against a disk failure; set a folder on another disk with "
    "`ragon-admin forge on --backup-dir PATH`."
)
NODE_UNPAIRED: Final[str] = "The chosen forge backup node is no longer paired."
# The admin page knows this one by its text (`AdminRunner._forge_backup_fields`).
NOT_CONFIRMED: Final[str] = "the chosen backup node did not confirm the copy"
ONLY_ADVISORS: Final[str] = (
    "every paired node is an advisor machine, which holds no copy of the forge; the backup stays on "
    "the forge's own disk and does not protect against a disk failure"
)
DUMP_FAILED: Final[str] = "the dump failed"
MANIFEST: Final[str] = "manifest.json"
# In the dump: the database, and `repos/<owner>/<name>.git`, three names deep.
DUMP_SQL: Final[str] = "forgejo-db.sql"
REPOSITORY_DEPTH: Final[int] = 3
# Repository metadata needed to list refs and verify objects.
REF_STORES: Final[frozenset[tuple[str, ...]]] = frozenset(
    {("HEAD",), ("config",), ("packed-refs",), ("refs",), ("reftable",), ("shallow",)}
)
# Readable legacy object formats that git fsck rejects by default.
FSCK_FORMAT_ERRORS: Final = (
    "badDate",
    "badDateOverflow",
    "badEmail",
    "badName",
    "badTimezone",
    "duplicateEntries",
    "missingEmail",
    "missingNameBeforeEmail",
    "missingSpaceBeforeDate",
    "missingSpaceBeforeEmail",
    "treeNotSorted",
    "zeroPaddedDate",
)
# Where a repository names the folders it borrows objects from.
ALTERNATES: Final = "objects/info/alternates"
# What can break a backup off: a full disk, a busy database, a command that hangs, no node id.
TAKE_FAULTS: Final = (
    OSError,
    RuntimeError,
    ValueError,
    subprocess.SubprocessError,
    sqlite3.Error,
    tarfile.TarError,
)
STATUS_NAME: Final[str] = "backup-status.json"
# Beside the data folder while a restore swaps it: which folders it moves, and whose set it is.
SWAP_JOURNAL: Final[str] = "restore-journal.json"
# The folder a rollback moves the set's data to: once it is there, the rollback has begun.
SWAP_UNDO: Final[str] = "undo"
SWAP_SET: Final[str] = "set"
SWAP_BUILDING: Final[str] = "building"
# Each setting a restore may change, and its copy of before (None: there was no such file).
SWAP_SETTINGS: Final[str] = "settings"
SWAP_RECORD: Final[str] = "record_state"
# In the secrets folder: those copies, until the restore is finished or undone.
SETTINGS_KEPT: Final[str] = ".before-restore"
# A received set while a second copy of the same name takes its place.
REPLACED: Final[str] = ".replaced-"
DENYLIST_KEY: Final[str] = "anonymity-denylist"
BUNDLE_LIMIT_BYTES: Final[int] = 200 * 1000**2
UNISTR_ESCAPE: Final[re.Pattern] = re.compile(
    r"\\\\|\\(?:u?([0-9A-Fa-f]{4})|\+([0-9A-Fa-f]{6})|U([0-9A-Fa-f]{8}))"
)
# `unistr()`'s escaped backslash, which decodes to one backslash.
ESCAPED_BACKSLASH: Final[str] = "\\\\"
# `git for-each-ref --format="%(refname) %(objectname)"` separates the two with a space.
REF_SEPARATOR: Final[str] = " "


class ForgeBackup:
    """Takes, sends, keeps, restores and checks backup sets."""

    # Whether the last `send` was refused because the node is an advisor machine.
    refused_as_advisor: bool = False

    @classmethod
    def local_dir(cls) -> Path:
        """Return the folder where the forge of record keeps its latest set.

        Returns:
            Path: Where the forge of record keeps its latest set.
        """
        return ForgeSettings.share_dir() / "dumps"

    @classmethod
    def received_dir(cls) -> Path:
        """Return the folder where a node keeps the sets other nodes sent.

        Returns:
            Path: Where a node keeps the sets other nodes sent (0700).
        """
        return ForgeSettings.share_dir() / "backups"

    @classmethod
    def repository_refs(cls, root: Path) -> dict[str, dict[str, str]] | None:
        """Read every ref of every repository in a repositories folder.

        Args:
            root: A repositories folder (`<owner>/<name>.git` below it).

        Returns:
            dict[str, dict[str, str]] | None: `owner/name` → ref → object, or None when git could
            not read a repository (its refs would read as none, like a repository with no commit).
        """
        found: dict[str, dict[str, str]] = {}
        for repository in sorted(root.glob("*/*.git")) if root.is_dir() else []:
            result = subprocess.run(
                ["git", "-C", str(repository), "for-each-ref", "--format=%(refname) %(objectname)"],
                capture_output=True,
                text=True,
                check=False,
            )
            if result.returncode != 0:
                return None
            refs = dict(
                line.split(REF_SEPARATOR, 1)
                for line in result.stdout.splitlines()
                if REF_SEPARATOR in line
            )
            found[f"{repository.parent.name}/{repository.name.removesuffix('.git')}"] = refs
        return found

    @classmethod
    def take(cls) -> Path | None:
        """Take a backup set on this node's forge.

        Returns:
            Path | None: The set's folder, or None when the dump failed.
        """
        with ForgeStorage.dump_lock():
            return cls._take_locked()

    @classmethod
    def _take_locked(cls) -> Path | None:
        name = cls._unused_name()
        data = ForgeSettings.data_dir()
        (data / "dumps").mkdir(parents=True, exist_ok=True)
        cls._sweep_scratch(ForgeSettings.share_dir(), *LOCAL_SCRATCH)
        # The dump runs while pushes are taken: the refs before and after it must agree, or the
        # manifest would not be the dump's and the set would never pass its restore check.
        before = cls.repository_refs(data / "git" / "repositories")
        result = ForgeContainer.forgejo(
            [
                "dump",
                "--quiet",
                "--type",
                "tar.gz",
                "--skip-log",
                "--skip-index",
                "--file",
                f"/var/lib/gitea/dumps/{name}.tar.gz",
            ],
            timeout=3600,
        )
        produced = data / "dumps" / f"{name}.tar.gz"
        if result.returncode != 0 or not produced.is_file():
            if produced.is_file():
                produced.unlink(missing_ok=True)
            print(f"❌ forgejo dump failed: {(result.stderr or result.stdout).strip()[-300:]}")
            return None
        refs = cls.repository_refs(data / "git" / "repositories")
        if refs is None or before is None:
            produced.unlink()
            print("❌ git could not read a repository, so the set would have no refs to check.")
            return None
        if refs != before:
            produced.unlink()
            print("❌ A push landed during the dump, so no set was kept; the next run takes one.")
            return None
        folder = cls.local_dir() / name
        try:
            cls._fill_set(folder, produced, refs)
        except BaseException:
            # A set without a manifest is pruned by nobody, and each night would add another.
            shutil.rmtree(folder, ignore_errors=True)
            produced.unlink(missing_ok=True)
            raise
        for older in cls.local_dir().iterdir():
            if older.is_dir() and older.name != name and SET_NAME.fullmatch(older.name):
                shutil.rmtree(older, ignore_errors=True)
        return folder

    @classmethod
    def _unused_name(cls) -> str:
        """Name a new set after the time, waiting out the second of a set that is already there."""
        while True:
            name = time.strftime("forge-%Y%m%d-%H%M%S", time.gmtime())
            if not (cls.local_dir() / name).exists():
                return name
            time.sleep(0.05)

    @classmethod
    def _fill_set(cls, folder: Path, produced: Path, refs: dict[str, dict[str, str]]) -> None:
        """Make a set of a finished dump, its manifest last.

        Args:
            folder: The new set's folder.
            produced: The dump, which moves into the set.
            refs: Every repository's refs, as they are in the dump.
        """
        name = folder.name
        data = ForgeSettings.data_dir()
        (folder / "bundles").mkdir(parents=True, exist_ok=True)
        Path(cls.local_dir()).chmod(0o700)
        shutil.move(str(produced), folder / "dump.tar.gz")
        database = folder / "forgejo.db"
        cls.snapshot_database(data / DATABASE_RELATIVE, database)
        cls._require_restorable(folder, refs)
        manifest = {"set": name, "node": cls.node_id(), "taken": int(time.time()), "refs": refs}
        secrets = {key: ForgeSettings.read_secret(key) for key in SECRET_FILES}
        # The push hook's denylist goes with the role, so a moved forge checks what this one did.
        secrets[DENYLIST_KEY] = ForgeAnonymity.read_denylist()
        descriptor = os.open(folder / "secrets.json", os.O_WRONLY | os.O_CREAT | os.O_TRUNC, 0o600)
        with os.fdopen(descriptor, "w") as handle:
            json.dump({key: value for key, value in secrets.items() if value}, handle)
        for full_name, repository_refs in refs.items():
            owner, repo = full_name.split("/", 1)
            # The dump holds every repository already; a bundle is the copy any git can read,
            # kept for the small ones (a fork with upstream's whole history would double the set).
            if (
                repository_refs
                and ForgeStorage.size(data / "git" / "repositories" / owner / f"{repo}.git")
                < BUNDLE_LIMIT_BYTES
            ):
                subprocess.run(
                    [
                        "git",
                        "-C",
                        str(data / "git" / "repositories" / owner / f"{repo}.git"),
                        "bundle",
                        "create",
                        "--quiet",
                        str(folder / "bundles" / f"{owner}__{repo}.bundle"),
                        "--all",
                    ],
                    capture_output=True,
                    check=False,
                )
        # Last and in one step: a set with a manifest is a whole set (`is_complete`).
        written = folder / f"{MANIFEST}.new"
        written.write_text(json.dumps(manifest, indent=1, sort_keys=True))
        cls._flush_tree(folder)
        written.replace(folder / MANIFEST)
        cls._flush(folder)

    @staticmethod
    def _flush(path: Path) -> None:
        """Wait until a file, or a folder's list of names, is on the disk and not only in memory.

        Args:
            path: The file or folder. Windows flushes neither when opened for reading.
        """
        if not hasattr(os, "O_DIRECTORY"):
            return
        descriptor = os.open(path, os.O_RDONLY)
        try:
            os.fsync(descriptor)
        finally:
            os.close(descriptor)

    @classmethod
    def _flush_tree(cls, top: Path) -> None:
        """Wait until a folder and everything in it is on the disk.

        Args:
            top: The folder.
        """
        for path in (top, *top.rglob("*")):
            if not path.is_symlink() and (path.is_file() or path.is_dir()):
                cls._flush(path)

    @staticmethod
    def is_complete(folder: Path) -> bool:
        """Tell a whole set from one whose backup broke off or still runs.

        Args:
            folder: A set's folder.

        Returns:
            bool: Whether its manifest, the last thing written, is there.
        """
        return (folder / MANIFEST).is_file()

    @classmethod
    def node_id(cls) -> str:
        """Return this node's id, never making one.

        The hourly backup and the forge's tick call this unattended. A node id that is missing
        there means something removed it, and a fresh one would silently move the node away from
        the id every secondary pins as its primary (and re-key the forge's sign-in client), so the
        caller fails loudly instead. The id is made only by the commands that set a node up.

        Returns:
            str: This node's id.

        Raises:
            RuntimeError: This machine has no node id.
        """
        from dreamference.node.node_identity import NodeIdentity

        node_id = NodeIdentity.read()
        if node_id is None:
            raise RuntimeError(
                "this machine has no node id (~/.config/dreamference/node-id); not making a new "
                "one here, because every secondary pins the old one. Restore the file from a backup."
            )
        return node_id

    @classmethod
    def send(cls, folder: Path, record: dict[str, Any]) -> bool:
        """Stream a set to a paired node.

        Args:
            folder: The set.
            record: The paired node's record.

        Returns:
            bool: Whether the node stored it.
        """
        from dreamference.advisor.serve_only import NO_FORGE
        from dreamference.node.node_pairing import NodePairing

        cls.refused_as_advisor = False
        try:
            command = NodePairing.ssh_command(record, f"forge-backup-receive {folder.name}")
        except LookupError as error:
            print(f"⚠️  {error}")
            return False
        packer = subprocess.Popen(
            ["tar", "-C", str(folder.parent), "-cf", "-", folder.name], stdout=subprocess.PIPE
        )
        try:
            result = subprocess.run(
                command,
                stdin=packer.stdout,
                capture_output=True,
                text=True,
                timeout=7200,
                check=False,
            )
        except subprocess.TimeoutExpired:
            # ssh is killed by now; the set counts as not sent, so the nightly status says so.
            print(f"⚠️  {record.get('name')} did not store the backup in time.")
            return False
        finally:
            if packer.stdout:
                packer.stdout.close()
            packer.wait()
        if result.returncode != 0:
            cls.refused_as_advisor = NO_FORGE in (result.stderr or "")
            print(
                f"⚠️  {record.get('name')} did not store the backup: {(result.stderr or '').strip()[-300:]}"
            )
        return result.returncode == 0 and packer.returncode == 0

    @staticmethod
    @contextmanager
    def _backup_lock() -> Iterator[None]:
        """Serialize manual backups, the timer and destination changes on the primary."""
        directory = ForgeSettings.secrets_dir()
        directory.mkdir(mode=0o700, parents=True, exist_ok=True)
        with (directory / "backup.lock").open("a+b") as handle:
            FileLock.lock(handle, wait=False)
            yield

    @classmethod
    def configure(cls, *, folder: Path | None = None, node: str | None = None) -> None:
        """Save the operator's choice of a dedicated folder or a paired node."""
        from dreamference.node.node_pairing import NodePairing

        if folder is not None:
            folder = folder.expanduser().resolve(strict=True)
            cls.check_folder(folder)
            with cls._backup_lock():
                cls._mark_folder(folder)
                ForgeSettings.write_secret(BACKUP_DESTINATION, f"{FOLDER_DESTINATION}:{folder}")
        elif node is not None:
            record = NodePairing.find(node, browse=False)
            if record is None:
                raise ValueError("Choose a paired node for the forge backup.")
            with cls._backup_lock():
                ForgeSettings.write_secret(
                    BACKUP_DESTINATION, f"{NODE_DESTINATION}:{record['node']}"
                )

    @classmethod
    def check_folder(cls, folder: Path) -> None:
        """Refuse an absent folder or a destination inside the live forge store."""
        if (
            not folder.is_absolute()
            or not folder.is_dir()
            or folder.resolve().is_relative_to(ForgeSettings.share_dir().resolve())
        ):
            raise ValueError("Choose an existing backup folder outside the forge store.")

    @classmethod
    def _mark_folder(cls, folder: Path) -> None:
        """Give the chosen folder a new id, and keep the id with the setting.

        Args:
            folder: The folder the operator chose.
        """
        marker = str(uuid.uuid4())
        path = folder / FOLDER_MARKER
        # The node that had the folder ends its publication first, and then finds the new id.
        with FileLock.holding(folder / FOLDER_LOCK, shared=True):
            # A new file, so that a link in the folder is never written through.
            path.unlink(missing_ok=True)
            descriptor = os.open(path, os.O_WRONLY | os.O_CREAT | os.O_EXCL, 0o600)
            with os.fdopen(descriptor, "w") as handle:
                handle.write(f"{marker}\n")
        ForgeSettings.write_secret(BACKUP_FOLDER_ID, marker)

    @classmethod
    def check_chosen_folder(cls, folder: Path) -> None:
        """Refuse a folder that is not the one the operator chose.

        An unmounted disk or share leaves its empty mount point, and another disk may be there.

        Args:
            folder: The configured destination.

        Raises:
            ValueError: The folder is missing, or does not hold the chosen folder's id.
        """
        cls.check_folder(folder)
        chosen = ForgeSettings.read_secret(BACKUP_FOLDER_ID)
        try:
            found = (folder / FOLDER_MARKER).read_text(encoding="utf-8").strip()
        except (OSError, ValueError):
            found = ""
        if not chosen or found != chosen:
            raise ValueError(FOLDER_UNAVAILABLE)

    @classmethod
    @contextmanager
    def _holding_chosen_folder(cls, folder: Path) -> Iterator[None]:
        """Keep every other node out of the chosen folder, which stays this node's meanwhile.

        Args:
            folder: The configured destination.

        Yields:
            None: While sets may be published and pruned there.

        Raises:
            OSError: The folder cannot be locked; nothing may be changed in it.
            ValueError: As `check_chosen_folder`.
        """
        # Before the lock too: an unmounted folder gets no lock file.
        cls.check_chosen_folder(folder)
        with FileLock.holding(folder / FOLDER_LOCK, shared=True):
            cls.check_chosen_folder(folder)
            yield

    @staticmethod
    def configured_destination() -> tuple[str, str]:
        """Read the selected kind and its path or paired node id."""
        kind, _, value = (ForgeSettings.read_secret(BACKUP_DESTINATION) or "").partition(":")
        return kind, value

    @classmethod
    def destination(cls) -> tuple[Path | None, dict[str, Any] | None]:
        """Resolve the configured destination, or the first confirmed pairing before selection."""
        from dreamference.node.node_pairing import NodePairing

        kind, value = cls.configured_destination()
        if kind == FOLDER_DESTINATION:
            return Path(value), None
        return None, next(
            (record for record in NodePairing.paired() if not value or record["node"] == value),
            None,
        )

    @classmethod
    def destination_warning(cls) -> tuple[str | None, str]:
        """Return a stable warning code and its operator-facing text."""
        folder, record = cls.destination()
        if folder is None:
            if record is not None:
                return None, ""
            if cls.configured_destination()[0] == NODE_DESTINATION:
                return "unavailable", NODE_UNPAIRED
            return "missing", NO_DESTINATION
        try:
            cls.check_chosen_folder(folder)
            if not ForgeDisk.apart(folder, ForgeSettings.data_dir()):
                return "same_disk", SAME_DISK
        except (OSError, RuntimeError, ValueError):
            return "unavailable", FOLDER_UNAVAILABLE
        return None, ""

    @classmethod
    def copy_to_folder(cls, source: Path, folder: Path) -> None:
        """Publish a complete private backup in the chosen folder and apply the retention."""
        with cls._holding_chosen_folder(folder):
            cls._sweep_scratch(folder, FOLDER_SCRATCH)
            cls.make_room(folder, source.name)
        with tempfile.TemporaryDirectory(prefix=FOLDER_SCRATCH, dir=folder) as temporary:
            staged = Path(temporary) / source.name
            shutil.copytree(source, staged)
            staged.chmod(0o700)
            cls._verify_staged(staged)
            cls._flush_tree(staged)
            # Another node may have been given the folder during the copy.
            with cls._holding_chosen_folder(folder):
                staged.rename(folder / source.name)
                cls._flush(folder)
                cls.keep(folder)

    @classmethod
    def run(cls, *, scheduled: bool = False) -> int:
        """Take a set on the forge of record and send it to exactly one destination.

        Args:
            scheduled: Skip quietly when the nightly job has no eligible forge here.

        Returns:
            int: The exit code.
        """
        from dreamference.forge.forge_service import ForgeService

        refusal = (
            ForgeService.primary_refusal()
            if ForgeSettings.role() == ROLE_RECORD
            else "Only the forge of record can take a backup."
        )
        if refusal:
            if scheduled:
                return 0
            print(f"❌ {refusal}")
            return 1
        try:
            with cls._backup_lock():
                return cls._run_locked()
        except BlockingIOError:
            print("⚠️  Another forge backup or destination change is in progress.")
            return 1

    @classmethod
    def _send_to_one_node(cls, folder: Path) -> tuple[list[str], str]:
        """Send a set to the chosen node, or choose the first paired node that stores it.

        A chosen node stays chosen while it is down. It is replaced only when it can never store a
        set again: it left the fleet, or it became an advisor machine.

        Args:
            folder: The set.

        Returns:
            tuple[list[str], str]: The name of the node that stored it, and what went wrong.
        """
        from dreamference.node.node_pairing import NodePairing

        paired = NodePairing.paired()
        _, chosen = cls.configured_destination()
        if chosen:
            record = next((item for item in paired if item["node"] == chosen), None)
            if record is not None:
                name = record.get("name") or chosen
                if cls.send(folder, record):
                    return [name], ""
                if not cls.refused_as_advisor:
                    return [], NOT_CONFIRMED
                print(f"⚠️  {name} is an advisor machine now; the backup goes to another node.")
            ForgeSettings.secret_path(BACKUP_DESTINATION).unlink(missing_ok=True)
        advisors_only = True
        for record in paired:
            if record["node"] == chosen:
                continue
            if cls.send(folder, record):
                ForgeSettings.write_secret(
                    BACKUP_DESTINATION, f"{NODE_DESTINATION}:{record['node']}"
                )
                return [record.get("name") or record["node"]], ""
            advisors_only = advisors_only and cls.refused_as_advisor
        return [], ONLY_ADVISORS if advisors_only else NOT_CONFIRMED

    @classmethod
    def _run_locked(cls) -> int:
        from dreamference.node.node_pairing import NodePairing

        try:
            folder = cls.take()
        except TAKE_FAULTS as fault:
            print(f"❌ The forge backup broke off: {fault}")
            folder = None
        if folder is None:
            cls.write_status({"ok": False, "error": DUMP_FAILED})
            return 1
        target, _ = cls.destination()
        _, warning = cls.destination_warning()
        if warning:
            print(f"⚠️  {warning}")
        sent: list[str] = []
        error = ""
        try:
            if target is not None:
                cls.copy_to_folder(folder, target)
            elif NodePairing.paired():
                sent, error = cls._send_to_one_node(folder)
            else:
                error = warning or NO_DESTINATION
        except (OSError, RuntimeError, ValueError) as fault:
            error = str(fault)
        ok = not error
        cls.write_status(
            {
                "ok": ok,
                "set": folder.name,
                "sent_to": sent,
                "saved_to_folder": ok and target is not None,
                "error": error,
            }
        )
        where = "the backup folder" if target is not None else ", ".join(sent)
        if ok:
            print(f"✅ Backup {folder.name} saved to {where}.")
        else:
            print(f"⚠️  Backup {folder.name} kept here: {error}")
        return 0 if ok else 1

    @classmethod
    def write_status(cls, status: dict[str, Any]) -> None:
        """Record the last backup's outcome, with the time, in the secrets folder.

        An outcome that cannot be written takes the one before it away: no news is better than
        the success of another night.

        Args:
            status: The last backup's outcome.
        """
        try:
            ForgeSettings.write_secret(STATUS_NAME, json.dumps({"at": int(time.time()), **status}))
        except OSError as fault:
            print(f"⚠️  The backup's outcome could not be recorded: {fault}")
            with suppress(OSError):
                ForgeSettings.secret_path(STATUS_NAME).unlink(missing_ok=True)

    @classmethod
    def status(cls) -> dict[str, Any] | None:
        """Read the last backup's outcome.

        Returns:
            dict[str, Any] | None: The last backup's outcome, or None.
        """
        try:
            return json.loads(ForgeSettings.secret_path(STATUS_NAME).read_text())
        except (OSError, ValueError):
            return None

    @staticmethod
    def _sweep_scratch(folder: Path, *prefixes: str) -> None:
        """Remove the scratch folders of runs that were killed, which clean up nothing themselves.

        Args:
            folder: Where the scratch folders are.
            prefixes: What their names start with.
        """
        with suppress(OSError):
            for item in folder.iterdir():
                if not item.name.startswith(prefixes) or item.is_symlink() or not item.is_dir():
                    continue
                # Not the time of the content, which an archive sets.
                if time.time() - item.stat().st_ctime > SCRATCH_STALE_S:
                    shutil.rmtree(item, ignore_errors=True)

    @classmethod
    def receive(cls, name: str, stream: IO[bytes]) -> int:
        """Store a set another node sends (the forced command's `forge-backup-receive`).

        Args:
            name: The set's name.
            stream: The tar stream (binary standard input).

        Returns:
            int: 0 when stored, 2 when refused.
        """
        if not SET_NAME.fullmatch(name):
            print("refused: not a backup set's name", flush=True)
            return 2
        root = cls.received_dir()
        root.mkdir(parents=True, exist_ok=True)
        Path(root).chmod(0o700)
        cls._sweep_scratch(root, RECEIVE_SCRATCH)
        cls._sweep_scratch(ForgeSettings.share_dir(), *LOCAL_SCRATCH)
        try:
            with cls._received_lock():
                cls._settle_replaced(root)
                cls.make_room(root, name)
        except OSError as error:
            print(f"refused: {error}", flush=True)
            return 2
        staging = Path(tempfile.mkdtemp(prefix=RECEIVE_SCRATCH, dir=root))
        try:
            with tarfile.open(fileobj=stream, mode="r|") as archive:
                archive.extractall(staging, filter="data")
            staged = staging / name
            if not (staged / MANIFEST).is_file():
                print("refused: the stream held no backup set", flush=True)
                return 2
            # Before it takes the place of a set that restores, or the retention counts it.
            cls._check_received(staged)
            cls._verify_staged(staged)
            cls._flush_tree(staged)
            with cls._received_lock():
                cls._settle_replaced(root)
                cls._publish_received(staged, root / name)
                cls.keep(root)
        except (tarfile.TarError, OSError, RuntimeError, ValueError) as error:
            print(f"refused: {error}", flush=True)
            return 2
        finally:
            shutil.rmtree(staging, ignore_errors=True)
        return 0

    @classmethod
    def _check_received(cls, staged: Path) -> None:
        """Check the archive layout before rebuilding a received set.

        Args:
            staged: The received set, still in its scratch folder.

        Raises:
            OSError: A file of the set is missing or cannot be read.
            RuntimeError: The set is incomplete or damaged.
            ValueError: Its manifest is no JSON.
            tarfile.TarError: Its dump is no archive.
        """
        cls._read_manifest(staged)
        try:
            with tarfile.open(staged / "dump.tar.gz", "r:gz") as archive:
                names = {os.path.normpath(member.name) for member in archive if member.isfile()}
        except (EOFError, zlib.error) as error:
            raise RuntimeError(f"the dump is truncated or corrupt: {error}") from error
        if DUMP_SQL not in names:
            raise RuntimeError("the dump holds no database")
        if names.isdisjoint((os.path.normpath(APP_INI_RELATIVE), "app.ini")):
            raise RuntimeError("the dump holds no app.ini")
        database = staged / "forgejo.db"
        if database.is_file() and not cls._sound_database(database):
            raise RuntimeError("the set's forgejo.db is damaged")

    @classmethod
    def _verify_staged(cls, staged: Path) -> None:
        """Rebuild a staged set and compare its refs before publishing it."""
        scratch_root = ForgeSettings.share_dir()
        scratch_root.mkdir(parents=True, exist_ok=True)
        cls._sweep_scratch(scratch_root, "forge-check-")
        with tempfile.TemporaryDirectory(prefix="forge-check-", dir=scratch_root) as scratch:
            data = Path(scratch) / "data"
            try:
                manifest = cls.unpack(staged, data)
            except tarfile.TarError as error:
                raise RuntimeError(f"the dump cannot be restored: {error}") from error
            if differences := cls.compare(manifest, data / "git" / "repositories"):
                raise RuntimeError(f"the dump restores with {len(differences)} refs different")

    @classmethod
    def _received_lock(cls) -> AbstractContextManager[None]:
        """Let one receiver at a time publish a set and apply the retention; never while it reads."""
        root = cls.received_dir()
        return FileLock.holding(root.with_name(f".{root.name}.lock"))

    @classmethod
    def _publish_received(cls, staged: Path, target: Path) -> None:
        """Put a flushed set in its place; a copy already there goes once the new one is on the disk.

        Args:
            staged: The set, on the same disk.
            target: Its place. The caller holds `_received_lock`.
        """
        try:
            if target.exists():
                target.replace(target.with_name(f"{REPLACED}{target.name}"))
            staged.replace(target)
            cls._flush(target.parent)
        finally:
            cls._settle_replaced(target.parent)

    @classmethod
    def _settle_replaced(cls, root: Path) -> None:
        """Put a copy set aside by `_publish_received` back, or remove it when the new one is there.

        Args:
            root: The received sets' folder. The caller holds `_received_lock`.
        """
        for held in root.glob(f"{REPLACED}*"):
            target = root / held.name.removeprefix(REPLACED)
            if not target.exists():
                held.replace(target)
                continue
            cls._flush(root)
            shutil.rmtree(held, ignore_errors=True)

    @classmethod
    def kept(cls, names: list[str]) -> list[str]:
        """Choose which received sets the retention keeps.

        Args:
            names: Set names (`forge-YYYYmmdd-HHMMSS`).

        Returns:
            list[str]: The sets to keep: the newest of each of the last seven days, then the
            newest of each of the four weeks before.
        """
        newest_per_day: dict[str, str] = {}
        for name in sorted(names, reverse=True):
            newest_per_day.setdefault(name[6:14], name)
        days = sorted(newest_per_day.values(), reverse=True)
        keep = days[:DAILY_KEPT]
        weeks: dict[str, str] = {}
        for name in days[DAILY_KEPT:]:
            stamp = time.strptime(name[6:14], "%Y%m%d")
            week = time.strftime("%G-%V", stamp)
            weeks.setdefault(week, name)
        return keep + sorted(weeks.values(), reverse=True)[:WEEKLY_KEPT]

    @staticmethod
    def set_names(root: Path) -> list[str]:
        """List the sets in a folder.

        Args:
            root: A destination's folder.

        Returns:
            list[str]: The sets' names, the oldest first.
        """
        return sorted(
            item.name for item in root.iterdir() if item.is_dir() and SET_NAME.fullmatch(item.name)
        )

    @classmethod
    def make_room(cls, root: Path, incoming: str) -> None:
        """Remove the sets the retention drops once a new one is here, before it is copied.

        Otherwise a destination without room for one set more than it keeps never takes one again.
        The newest complete set stays until the new one is in place. That set may be one whose own
        flush broke off, so the folder is flushed before anything goes.

        Args:
            root: The destination's folder.
            incoming: The new set's name.
        """
        names = cls.set_names(root)
        stays = {*cls.kept([*names, incoming]), incoming}
        stays.update([name for name in names if cls.is_complete(root / name)][-1:])
        leaving = [name for name in names if name not in stays]
        if leaving:
            cls._flush(root)
        for name in leaving:
            shutil.rmtree(root / name, ignore_errors=True)

    @classmethod
    def keep(cls, root: Path) -> None:
        """Apply the retention to the received sets, and keep bundles in the newest only.

        Args:
            root: The received sets' folder.
        """
        names = cls.set_names(root)
        keep = set(cls.kept(names))
        newest = max(names) if names else None
        for name in names:
            if name not in keep:
                shutil.rmtree(root / name, ignore_errors=True)
            elif name != newest:
                shutil.rmtree(root / name / "bundles", ignore_errors=True)

    @staticmethod
    def _mac_backup_dir() -> Path | None:
        if system() != DARWIN:
            return None
        try:
            with MAC_BACKUP_DAEMON.open("rb") as descriptor:
                daemon = plistlib.load(descriptor)
        except (OSError, ValueError):
            return None
        args = daemon.get("ProgramArguments") if isinstance(daemon, dict) else None
        if (
            not isinstance(args, list)
            or len(args) != MAC_BACKUP_ARG_COUNT
            or not isinstance(args[-1], str)
        ):
            return None
        path = Path(args[-1])
        return path if path.is_absolute() else None

    @classmethod
    def latest(cls, origin: str | None = None) -> Path | None:
        """Find the newest set this node holds, received or its own.

        Args:
            origin: Only the sets taken on the node with this id count; None for all.

        Returns:
            Path | None: The newest set this node holds, received or its own.
        """
        from dreamference.forge.forge_first_node import ForgeFirstNode

        received = cls.received_dir()
        with suppress(OSError):
            if any(received.glob(f"{REPLACED}*")):
                with cls._received_lock():
                    cls._settle_replaced(received)
        roots = [received, cls.local_dir()]
        kind, external = cls.configured_destination()
        if kind == FOLDER_DESTINATION:
            path = Path(external)
            try:
                cls.check_folder(path)
            except (OSError, RuntimeError, ValueError):
                pass
            else:
                roots.insert(0, path)
        mac_backups = cls._mac_backup_dir()
        if mac_backups is not None:
            roots.append(mac_backups)
        sets = [
            item
            for root in roots
            if root.is_dir()
            for item in root.iterdir()
            if item.is_dir()
            and SET_NAME.fullmatch(item.name)
            and cls.is_complete(item)
            and origin in (None, ForgeFirstNode.origin(item))
        ]
        return max(sets, key=lambda item: item.name) if sets else None

    @classmethod
    def _read_manifest(cls, folder: Path) -> dict[str, Any]:
        """Read a set's manifest, and see that its secrets can be read.

        Args:
            folder: The set.

        Returns:
            dict[str, Any]: The manifest.

        Raises:
            RuntimeError: It lists no refs, or the secrets cannot be read.
        """
        manifest = json.loads((folder / MANIFEST).read_text())
        # A received set is another node's word: its refs are compared after the data is replaced.
        refs = manifest.get("refs") if isinstance(manifest, dict) else None
        if not isinstance(refs, dict) or not all(isinstance(r, dict) for r in refs.values()):
            raise RuntimeError("the set's manifest lists no refs")
        try:
            json.loads((folder / "secrets.json").read_text())
        except (OSError, ValueError) as error:
            # Without them the push hook's denylist would stay behind (`restore_secrets`).
            raise RuntimeError("the set's secrets are not readable") from error
        return manifest

    @classmethod
    def unpack(cls, folder: Path, target: Path) -> dict[str, Any]:
        """Build a data folder from a backup set.

        The dump's data and repositories go in place, the database is rebuilt from its SQL, and
        the dump's `app.ini` (and so its secrets) is kept.

        Args:
            folder: The set.
            target: An empty folder to build into.

        Returns:
            dict[str, Any]: The set's manifest.

        Raises:
            RuntimeError: The set is incomplete or its database or Git objects could not be read.
        """
        manifest = cls._read_manifest(folder)
        target.parent.mkdir(parents=True, exist_ok=True)
        extract = Path(tempfile.mkdtemp(prefix="forge-restore-", dir=target.parent))
        try:
            try:
                with tarfile.open(folder / "dump.tar.gz", "r:gz") as archive:
                    archive.extractall(extract, filter="data")
            except (EOFError, zlib.error) as error:
                raise RuntimeError(f"the dump is truncated or corrupt: {error}") from error
            sql = extract / DUMP_SQL
            if not sql.is_file():
                raise RuntimeError("the dump holds no database")
            target.mkdir(parents=True, exist_ok=True)
            if (extract / "data").is_dir():
                shutil.move(str(extract / "data"), target / "data")
            for stale in (target / "data").glob("forgejo.db*"):
                stale.unlink()
            (target / "git").mkdir(exist_ok=True)
            if (extract / "repos").is_dir():
                shutil.move(str(extract / "repos"), target / "git" / "repositories")
            else:
                (target / "git" / "repositories").mkdir()
            ini = extract / APP_INI_RELATIVE
            ini = ini if ini.is_file() else extract / "app.ini"
            (target / APP_INI_RELATIVE).parent.mkdir(parents=True, exist_ok=True)
            shutil.copy2(ini, target / APP_INI_RELATIVE)
            database = target / DATABASE_RELATIVE
            database.parent.mkdir(parents=True, exist_ok=True)
            cls._restore_database(folder, sql, database)
            root = target / "git" / "repositories"
            repositories = {
                f"{repo.parent.name}/{repo.stem}" for repo in root.glob("*/*.git") if repo.is_dir()
            }
            cls._require_database_repositories(database, manifest["refs"].keys() & repositories)
            cls._require_repository_objects(root)
        finally:
            shutil.rmtree(extract, ignore_errors=True)
        return manifest

    @classmethod
    def _require_restorable(cls, folder: Path, refs: dict[str, dict[str, str]]) -> None:
        """Refuse a new set whose restore would be refused, before any older set goes.

        The dump, the refs and the snapshot are read one after the other while the forge runs, so
        the archive itself says which repositories, refs and objects a restore finds. Unpack
        only the database SQL, settings and Git data needed to check the set in isolation.

        Args:
            folder: The new set, with its dump and the snapshot, if one was made.
            refs: Every repository's refs, as they go into the manifest.

        Raises:
            RuntimeError: The dump or its database is damaged, its settings or Git data are missing,
                its refs are not the manifest's, or the object of a ref is not in it.
        """
        scratch = Path(tempfile.mkdtemp(prefix="forge-check-", dir=ForgeSettings.share_dir()))
        try:
            try:
                with tarfile.open(folder / "dump.tar.gz", "r:gz") as archive:
                    repositories = cls._read_dump(archive, scratch)
            except (EOFError, zlib.error, tarfile.TarError) as error:
                raise RuntimeError(f"the dump is truncated or corrupt: {error}") from error
            if not (scratch / DUMP_SQL).is_file():
                raise RuntimeError("the dump holds no database")
            if not any((scratch / ini).is_file() for ini in (APP_INI_RELATIVE, "app.ini")):
                raise RuntimeError("the dump holds no app.ini")
            database = scratch / "forgejo.db"
            cls._restore_database(folder, scratch / DUMP_SQL, database)
            cls._require_database_repositories(database, refs.keys() & repositories.keys())
            cls._require_git_data(scratch / "repos", repositories, refs)
        finally:
            shutil.rmtree(scratch, ignore_errors=True)

    @classmethod
    def _require_git_data(
        cls, root: Path, repositories: dict[str, set[str]], refs: dict[str, dict[str, str]]
    ) -> None:
        """Refuse a dump whose repositories git would not read, or that lack a ref or its object.

        Args:
            root: The repositories folder `_read_dump` filled.
            repositories: What the dump holds of each repository, as `_read_dump` found it.
            refs: Every repository's refs, as they go into the manifest.

        Raises:
            RuntimeError: The dump's Git data is not whole.
        """
        for name, held in repositories.items():
            # Without both folders git does not take it for a repository, here or restored.
            for needed in ("objects", "refs"):
                if needed not in held:
                    raise RuntimeError(f"the dump holds no {needed} folder for {name}")
                (root / f"{name}.git" / needed).mkdir(parents=True, exist_ok=True)
        cls._require_repository_objects(root)
        differences = cls.compare({"refs": refs}, root)
        if differences:
            raise RuntimeError(f"the dump's refs are not the forge's: {differences[0]}")

    @staticmethod
    def _read_dump(archive: tarfile.TarFile, target: Path) -> dict[str, set[str]]:
        """Extract database SQL, settings and the Git data a restore checks.

        Args:
            archive: The open dump.
            target: The scratch directory for validation.

        Returns:
            dict[str, set[str]]: Each repository and its top-level directories in the dump.
        """
        repositories: dict[str, set[str]] = {}
        for member in archive:
            parts = PurePosixPath(member.name).parts
            in_repository = parts[REPOSITORY_DEPTH:] if parts[:1] == ("repos",) else ()
            if (
                parts in {(DUMP_SQL,), ("app.ini",), PurePosixPath(APP_INI_RELATIVE).parts}
                or in_repository[:1] in REF_STORES
                or in_repository[:1] == ("objects",)
            ):
                archive.extract(member, target, filter="data")
            # An archive need not list directories separately from their contents.
            if parts[:1] != ("repos",) or len(parts) < REPOSITORY_DEPTH:
                continue
            owner, repo = parts[1:REPOSITORY_DEPTH]
            if not repo.endswith(".git") or (not in_repository and not member.isdir()):
                continue
            held = repositories.setdefault(f"{owner}/{repo.removesuffix('.git')}", set())
            if in_repository and (member.isdir() or len(in_repository) > 1):
                held.add(in_repository[0])
        return repositories

    @staticmethod
    def _require_repository_objects(root: Path) -> None:
        """Check that the repositories unpacked under root can read their own objects."""
        env = {name: value for name, value in os.environ.items() if not name.startswith("GIT_")}
        env["GIT_NO_LAZY_FETCH"] = "1"
        env["LC_ALL"] = "C"
        format_options = [
            arg for error in FSCK_FORMAT_ERRORS for arg in ("-c", f"fsck.{error}=warn")
        ]
        for repository in sorted(root.glob("*/*.git")):
            # Paths on the source forge cannot supply objects on the recovery node.
            (repository / ALTERNATES).unlink(missing_ok=True)
            result = subprocess.run(
                [
                    "git",
                    "--git-dir",
                    str(repository),
                    *format_options,
                    "fsck",
                    "--full",
                    "--no-reflogs",
                    "--no-dangling",
                ],
                env=env,
                stdout=subprocess.PIPE,
                stderr=subprocess.STDOUT,
                encoding="utf-8",
                errors="replace",
                check=False,
            )
            if result.returncode:
                first_error = next(
                    (
                        line
                        for line in result.stdout.splitlines()
                        if line and not line.startswith(("warning:", "notice:", "hint:"))
                    ),
                    "",
                )
                detail = f": {first_error}" if first_error else ""
                raise RuntimeError(
                    f"unreadable Git objects in {repository.parent.name}/{repository.stem}{detail}"
                )

    @classmethod
    def _restore_database(cls, folder: Path, sql: Path, database: Path) -> None:
        """Put the database a restore of a set uses in place: its snapshot, else the dump's SQL.

        Args:
            folder: The set.
            sql: The dump's `forgejo-db.sql`.
            database: The SQLite file to create.

        Raises:
            RuntimeError: The snapshot is damaged, or the SQL did not run.
        """
        if (folder / "forgejo.db").is_file():
            shutil.copy2(folder / "forgejo.db", database)
            if not cls._sound_database(database):
                raise RuntimeError("the set's forgejo.db is damaged")
        else:
            cls.rebuild_database(sql, database)

    @classmethod
    def unistr(cls, text: str | None) -> str | None:
        r"""Decode text as SQLite's `unistr()` (3.50) does.

        The dump's SQL calls it for escaped characters, and older SQLite libraries lack it.

        Args:
            text: The escaped text.

        Returns:
            str | None: The text with `\XXXX`, `\uXXXX`, `\+XXXXXX`, `\UXXXXXXXX` and `\\` decoded.
        """
        if text is None:
            return None
        return UNISTR_ESCAPE.sub(
            lambda match: (
                "\\"
                if match.group(0) == ESCAPED_BACKSLASH
                else chr(int(match.group(1) or match.group(2) or match.group(3), 16))
            ),
            text,
        )

    @classmethod
    def rebuild_database(cls, sql: Path, database: Path) -> None:
        """Rebuild the SQLite database from the dump's SQL.

        Args:
            sql: The dump's `forgejo-db.sql`.
            database: The SQLite file to create.

        Raises:
            RuntimeError: The SQL did not run.
        """
        connection = sqlite3.connect(database)
        connection.create_function("unistr", 1, cls.unistr, deterministic=True)
        try:
            connection.set_authorizer(cls._authorize_dump)
            connection.executescript(sql.read_text(encoding="utf-8"))
            connection.commit()
        except sqlite3.Error as error:
            raise RuntimeError(f"the database could not be rebuilt: {error}") from error
        finally:
            connection.close()

    @staticmethod
    def _authorize_dump(
        action: int, arg: str | None, _value: str | None, _database: str | None, _source: str | None
    ) -> int:
        """Keep SQL replay confined to SQLite's scratch database."""
        if action == sqlite3.SQLITE_ATTACH or (
            action == sqlite3.SQLITE_PRAGMA
            and arg in {"data_store_directory", "temp_store_directory"}
        ):
            return sqlite3.SQLITE_DENY
        return sqlite3.SQLITE_OK

    @staticmethod
    def _sound_database(database: Path) -> bool:
        """Tell a Forgejo database from an empty, cut or foreign file.

        Args:
            database: A copy to look at, never a published set's own file: SQLite may write
                beside it.

        Returns:
            bool: Whether SQLite finds no damage and Forgejo's `user` table is there.
        """
        connection = sqlite3.connect(database)
        try:
            # An empty file is a sound database without tables.
            return (
                connection.execute("PRAGMA quick_check(1)").fetchone() == ("ok",)
                and connection.execute(
                    "SELECT 1 FROM sqlite_master WHERE type = 'table' AND name = 'user'"
                ).fetchone()
                is not None
            )
        except sqlite3.Error:
            return False
        finally:
            connection.close()

    @staticmethod
    def _require_database_repositories(database: Path, repositories: set[str]) -> None:
        """Refuse a database that names repositories missing from its backup.

        Forgejo keeps the row of a queued, running or failed migration at status 1
        (`RepositoryBeingMigrated`), with or without Git data: such a row is not checked.
        """
        # The snapshot is closed and self-contained. Reading it must not create WAL sidecars.
        uri = f"{database.absolute().as_uri()}?mode=ro&immutable=1"
        try:
            with closing(sqlite3.connect(uri, uri=True)) as db:
                rows = db.execute(
                    "SELECT u.lower_name, r.lower_name FROM repository AS r "
                    'LEFT JOIN "user" AS u ON u.id = r.owner_id WHERE r.status != 1'
                )
                missing = sorted(
                    f"{owner}/{repo}"
                    for owner, repo in rows
                    if f"{owner}/{repo}" not in repositories
                )
        except sqlite3.Error as error:
            raise RuntimeError(
                f"the database repository list could not be read: {error}"
            ) from error
        if missing:
            raise RuntimeError(f"the backup is missing Git data for {', '.join(missing)}")

    @classmethod
    def snapshot_database(cls, source: Path, target: Path) -> bool:
        """Copy the live database consistently.

        SQLite's backup API reads a snapshot while Forgejo keeps writing in WAL mode.

        Args:
            source: The live database.
            target: The copy.

        Returns:
            bool: Whether the copy was made.
        """
        try:
            with (
                sqlite3.connect(f"file:{source}?mode=ro", uri=True) as live,
                sqlite3.connect(target) as copy,
            ):
                live.backup(copy)
        except sqlite3.Error:
            target.unlink(missing_ok=True)
            return False
        return True

    @classmethod
    def compare(cls, manifest: dict[str, Any], repositories: Path) -> list[str]:
        """Compare the refs in a repositories folder with a set's manifest.

        Args:
            manifest: A set's manifest.
            repositories: A repositories folder.

        Returns:
            list[str]: Every difference (`owner/name: ref`), empty when every ref matches.
        """
        actual = cls.repository_refs(repositories)
        if actual is None:
            return [f"{repositories}: git could not read a repository"]
        differences = []
        for full_name, refs in manifest.get("refs", {}).items():
            have = actual.get(full_name, {})
            differences += [
                f"{full_name}: {ref}" for ref, sha in refs.items() if have.get(ref) != sha
            ]
            differences += [f"{full_name}: {ref} (extra)" for ref in have if ref not in refs]
        return differences

    @classmethod
    def check(cls, folder: Path | None = None) -> int:
        """Check that a set restores (`forge restore --check`), touching nothing running.

        The set is restored into a scratch folder, its database rebuilt, its Git objects checked,
        and every ref compared with the manifest.

        Args:
            folder: The set; the newest this node holds when None.

        Returns:
            int: 0 when the set restores with every ref, 1 otherwise.
        """
        folder = folder or cls.latest()
        if folder is None:
            print("❌ This node holds no backup set.")
            return 1
        ForgeSettings.share_dir().mkdir(parents=True, exist_ok=True)
        cls._sweep_scratch(ForgeSettings.share_dir(), *LOCAL_SCRATCH)
        scratch = Path(tempfile.mkdtemp(prefix="forge-check-", dir=ForgeSettings.share_dir()))
        try:
            manifest = cls.unpack(folder, scratch / "data")
            differences = cls.compare(manifest, scratch / "data" / "git" / "repositories")
        except (RuntimeError, OSError, ValueError, tarfile.TarError) as error:
            print(f"❌ {folder.name} does not restore: {error}")
            return 1
        finally:
            shutil.rmtree(scratch, ignore_errors=True)
        if differences:
            print(
                f"❌ {folder.name} restores with {len(differences)} refs different: {', '.join(differences[:10])}"
            )
            return 1
        print(
            f"✅ {folder.name} restores: {sum(len(r) for r in manifest['refs'].values())} refs in "
            f"{len(manifest['refs'])} repositories match."
        )
        return 0

    @classmethod
    def restore_secrets(cls, folder: Path) -> None:
        """Write the set's secrets as this node's (a restore makes this node the set's forge).

        Args:
            folder: The set.
        """
        try:
            secrets = json.loads((folder / "secrets.json").read_text())
        except (OSError, ValueError):
            return
        for key in SECRET_FILES:
            if secrets.get(key):
                ForgeSettings.write_secret(key, secrets[key])
        denylist = Path(DENYLIST).expanduser()
        if secrets.get(DENYLIST_KEY) and not denylist.exists():
            denylist.parent.mkdir(parents=True, exist_ok=True)
            descriptor = os.open(denylist, os.O_WRONLY | os.O_CREAT | os.O_EXCL, 0o600)
            with os.fdopen(descriptor, "w") as handle:
                handle.write(secrets[DENYLIST_KEY])

    @classmethod
    def install_data(
        cls, folder: Path, *, record_state: dict[str, Any] | None = None
    ) -> tuple[dict[str, Any] | None, Path | None]:
        """Replace this node's data folder with the set's, moving the current one aside.

        The swap can be undone until the caller ends it, with `finish_swap` once the set's role is
        written or with `undo_swap`.

        Args:
            folder: The set.
            record_state: The role changes to replay when resuming an interrupted restore.

        Returns:
            tuple[dict[str, Any] | None, Path | None]: The manifest (None on failure) and
            where the previous data folder was moved.

        Raises:
            OSError: The set could not be put in place, as on a full disk; the data folder of
                before is back, or `undo_swap` brings it back.
            ForgeStateError: As `settle_swap`; nothing was changed.
        """
        cls.settle_swap()
        data = ForgeSettings.data_dir()
        building = data.with_name(f"data.restoring-{int(time.time())}")
        try:
            manifest = cls.unpack(folder, building)
            if cls.compare(manifest, building / "git" / "repositories"):
                raise RuntimeError("the restored repositories differ from the backup manifest")
        except (RuntimeError, OSError, ValueError, tarfile.TarError) as error:
            print(f"❌ {folder.name} does not restore: {error}")
            shutil.rmtree(building, ignore_errors=True)
            return None, None
        except BaseException:
            shutil.rmtree(building, ignore_errors=True)
            raise
        aside = None
        if data.exists():
            aside = data.with_name(f"data.before-{time.strftime('%Y%m%d-%H%M%S', time.gmtime())}")
        try:
            cls._flush_tree(building)
            settings = cls._keep_settings()
            swap: dict[str, Any] = {
                SWAP_SET: str(folder.absolute()),
                SWAP_BUILDING: building.name,
                "aside": aside.name if aside else None,
                # Named now: a rollback on a full disk can rename, but not write.
                SWAP_UNDO: f"data.undone-{time.time_ns()}",
                SWAP_SETTINGS: settings,
            }
            if record_state is not None:
                swap[SWAP_RECORD] = record_state
            cls._write_journal(swap)
            if aside:
                Path(data).replace(aside)
            Path(building).replace(data)
            cls.restore_secrets(folder)
            ForgeAppIni.write(data, cls.host_name(), ROLE_RECORD)
        except BaseException:
            if building.exists():
                if aside and aside.exists():
                    aside.replace(data)
                # Before the new data goes: the next start would finish with what is left of it.
                cls._drop_journal()
                shutil.rmtree(building, ignore_errors=True)
            raise
        return manifest, aside

    @classmethod
    def finish_swap(cls) -> None:
        """Keep the data `install_data` put in place: the swap can no longer be undone.

        Raises:
            OSError: The swap is not on the disk; it can still be undone.
        """
        journal = ForgeSettings.share_dir() / SWAP_JOURNAL
        if not journal.exists():
            return
        swap = cls._read_journal()
        if SWAP_RECORD in swap:
            data = ForgeSettings.data_dir()
            directories = {Path(path).parent for path in swap[SWAP_SETTINGS]}
            directories.update((ForgeAppIni.path(data).parent, data / "ragon"))
            for directory in sorted(directories):
                if directory.is_dir():
                    cls._flush(directory)
        cls._flush(journal.parent)
        journal.unlink()
        # A journal that a power cut brings back is settled once more, with the same result.
        with suppress(OSError):
            cls._flush(journal.parent)
        cls._forget_settings()

    @classmethod
    def swap_pending(cls) -> bool:
        """Tell whether a restore or its rollback is still to be settled."""
        return (ForgeSettings.share_dir() / SWAP_JOURNAL).exists()

    @classmethod
    def undo_swap(cls) -> None:
        """Put the data and the settings of before back when `install_data` replaced them.

        Nothing is done when the swap was finished, or not begun.

        Raises:
            OSError: A folder or a setting could not be put back; the next start tries again.
        """
        with ForgeSettings.state_lock():
            if not (ForgeSettings.share_dir() / SWAP_JOURNAL).exists():
                return
            data = ForgeSettings.data_dir()
            swap = cls._read_journal()
            # With the set's folder still there, the next start finishes the restore instead.
            if SWAP_BUILDING in swap and not data.with_name(swap[SWAP_BUILDING]).exists():
                cls.put_data_back(data.with_name(swap["aside"]) if swap["aside"] else None)

    @classmethod
    def _read_journal(cls) -> dict[str, Any]:
        """Read the pending data move.

        Raises:
            ForgeStateError: It names no data move.
        """
        journal = ForgeSettings.share_dir() / SWAP_JOURNAL
        try:
            swap = json.loads(journal.read_text(encoding="utf-8"))
            names = [swap["aside"] or "", swap.get(SWAP_UNDO, "")]
            for path, copy in swap.get(SWAP_SETTINGS, {}).items():
                names += [path, copy or ""]
            if SWAP_SET in swap or SWAP_UNDO not in swap:
                names += [swap[SWAP_SET], swap[SWAP_BUILDING]]
            if SWAP_RECORD in swap and swap[SWAP_RECORD].get("role") != ROLE_RECORD:
                raise ValueError("the swap names no forge of record")
            if not all(isinstance(name, str) for name in names):
                raise TypeError("a name is not a text")
        except (ValueError, KeyError, TypeError, AttributeError) as error:
            raise ForgeStateError(
                f"{journal} cannot be read, so the restore it is about is not finished"
            ) from error
        return swap

    @classmethod
    def _write_journal(cls, swap: dict[str, Any]) -> None:
        """Record a pending data move before changing the live directory."""
        journal = ForgeSettings.share_dir() / SWAP_JOURNAL
        written = journal.with_name(f"{SWAP_JOURNAL}.new")
        written.write_text(json.dumps(swap), encoding="utf-8")
        cls._flush(written)
        written.replace(journal)
        cls._flush(journal.parent)

    @classmethod
    def _drop_journal(cls) -> None:
        """Forget the swap, once the renames it names are on the disk."""
        journal = ForgeSettings.share_dir() / SWAP_JOURNAL
        cls._flush(journal.parent)
        journal.unlink(missing_ok=True)
        cls._flush(journal.parent)
        cls._forget_settings()

    @classmethod
    def settle_swap(cls) -> None:
        """Finish a restore or rollback interrupted while it swapped the data folder.

        A restore installs the staged set if it is still there, or puts the former data back.
        A rollback puts the former data and settings back. The forge stays stopped until this returns.

        Raises:
            OSError: A folder or a secret could not be written; the next call tries again.
            ForgeStateError: The journal cannot be read.
        """
        journal = ForgeSettings.share_dir() / SWAP_JOURNAL
        # A restore holds the lock from its first rename to its last.
        with ForgeSettings.state_lock():
            if not journal.exists():
                return
            data = ForgeSettings.data_dir()
            swap = cls._read_journal()
            aside = data.with_name(swap["aside"]) if swap["aside"] else None
            # A rollback without a restore's journal names no set.
            undo = data.with_name(swap[SWAP_UNDO]) if SWAP_UNDO in swap else None
            if undo and (SWAP_SET not in swap or undo.exists()):
                cls._finish_rollback(data, undo, aside, swap.get(SWAP_SETTINGS, {}))
                return
            folder, building = Path(swap[SWAP_SET]), data.with_name(swap[SWAP_BUILDING])
            undone = data.with_name(f"data.undone-{time.time_ns()}")
            # A start prepares an empty data folder; a set's always holds this one (`unpack`).
            in_place = (data / "git" / "repositories").is_dir() and (not aside or aside.exists())
            if building.is_dir():
                if data.exists():
                    data.replace(aside if aside and not aside.exists() else undone)
                building.replace(data)
                in_place = True
            elif aside and aside.exists() and not in_place:
                if data.exists():
                    data.replace(undone)
                aside.replace(data)
            if in_place:
                cls.restore_secrets(folder)
                if SWAP_RECORD in swap:
                    from dreamference.forge.forge_move import ForgeMove

                    ForgeAppIni.write(data, cls.host_name(), ROLE_RECORD)
                    ForgeMove._apply_record_state(swap[SWAP_RECORD], aside)
                    cls.finish_swap()
                    return
            cls._drop_journal()

    @classmethod
    def put_data_back(cls, aside: Path | None) -> None:
        """Undo `install_data`: remove the set's data and put back what was there before.

        The journal of `install_data` already names the rollback; only without one is it written.

        Args:
            aside: Where `install_data` moved the data of before, or None when there was none.
        """
        data = ForgeSettings.data_dir()
        with ForgeSettings.state_lock():
            if not (ForgeSettings.share_dir() / SWAP_JOURNAL).exists():
                undone = f"data.undone-{time.time_ns()}"
                cls._write_journal({SWAP_UNDO: undone, "aside": aside.name if aside else None})
            swap = cls._read_journal()
            undo = data.with_name(swap[SWAP_UNDO])
            cls._finish_rollback(data, undo, aside, swap.get(SWAP_SETTINGS, {}))

    @classmethod
    def _finish_rollback(
        cls, data: Path, undone: Path, aside: Path | None, settings: dict[str, str | None]
    ) -> None:
        """Finish a rollback, keeping its displaced directory until the journal is retired."""
        if not undone.exists():
            data.replace(undone)
        # On the disk before a setting goes back: without it the next start finishes the restore.
        cls._flush(data.parent)
        if aside:
            if aside.exists():
                # Unit installation can recreate a skeleton before startup settles the swap.
                if data.exists():
                    data.replace(data.with_name(f"data.undone-{time.time_ns()}"))
                aside.replace(data)
            elif not data.is_dir():
                raise ForgeStateError(f"the former forge data at {aside} is missing")
        cls._put_settings_back(settings)
        cls._drop_journal()
        shutil.rmtree(undone, ignore_errors=True)

    @classmethod
    def _keep_settings(cls) -> dict[str, str | None]:
        """Copy the settings a restore may change, before anything changes.

        A full disk then does not stop their way back: each copy is only renamed.

        Returns:
            dict[str, str | None]: Each setting's path and its copy's, or None for a missing file.
        """
        folder = ForgeSettings.secrets_dir()
        folder.mkdir(mode=0o700, parents=True, exist_ok=True)
        kept = folder / SETTINGS_KEPT
        # No journal names these: a restore was cut off before its swap, or after its end.
        cls._forget_settings()
        kept.mkdir(mode=0o700)
        settings: dict[str, str | None] = {}
        for path in (
            *(ForgeSettings.secret_path(key) for key in SECRET_FILES),
            Path(DENYLIST).expanduser(),
            ForgeSettings.state_path(),
            ForgeSettings.config_path(),
        ):
            copy = kept / str(len(settings))
            if path.exists():
                shutil.copy2(path, copy)
            settings[str(path)] = str(copy) if copy.exists() else None
        cls._flush_tree(kept)
        cls._flush(folder)
        return settings

    @classmethod
    def _forget_settings(cls) -> None:
        """Remove the copies of `_keep_settings`; the caller has no more use for them."""
        shutil.rmtree(ForgeSettings.secrets_dir() / SETTINGS_KEPT, ignore_errors=True)

    @classmethod
    def _put_settings_back(cls, settings: dict[str, str | None]) -> None:
        """Put the settings back as they were; one that cannot be does not stop the others.

        A second call finishes what the first one left: a copy that is gone is back in its place.

        Args:
            settings: As `_keep_settings` returns them.

        Raises:
            OSError: A setting could not be put back; its copy is still there.
        """
        fault: OSError | None = None
        for name, kept in settings.items():
            path = Path(name)
            try:
                if kept is None:
                    path.unlink(missing_ok=True)
                elif Path(kept).exists() and not cls._same_content(Path(kept), path):
                    Path(kept).replace(path)
                if path.parent.is_dir():
                    cls._flush(path.parent)
            except OSError as error:
                fault = fault or error
        if fault:
            raise fault

    @staticmethod
    def _same_content(kept: Path, path: Path) -> bool:
        """Tell whether a setting never changed: it may be in a folder that allows no rename."""
        try:
            return path.read_bytes() == kept.read_bytes()
        except FileNotFoundError:
            return False

    @classmethod
    def host_name(cls) -> str:
        """Return this machine's short host name.

        Returns:
            str: This machine's name, as clients reach it (`<name>.local`).
        """
        import socket

        return socket.gethostname().split(".")[0]
