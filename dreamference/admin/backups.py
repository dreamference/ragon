"""Backups of a node (Admin row A40): the encrypted backup, its key, the destination and the schedule.

A backup holds the account store and the settings, so every file is encrypted (AES-256-GCM) with a
key scrypt derives from the backup passphrase that ``backup.destination`` asks for. The node keeps
the derived key in a ``0600`` file in its state directory and never the passphrase; restoring on a
node that does not hold the key asks for the passphrase and keeps the derived key once the backup
decrypts. Nothing in a file is readable without it.

A backup goes only to a place ``backup.destinations`` lists, and both that list and the mount's
identity are checked again when each backup (a scheduled one included) starts, so a share that was
unmounted or replaced is refused rather than written. The file name and ``createdAt`` are bound in
the AEAD associated data so a renamed old backup is refused on restore.

Everything lives under the ``home`` the class is built with, so tests use a temporary one. User-facing
text is in ``MESSAGES`` (English source; the keys move to the translation table in one step).
"""

from __future__ import annotations

import base64
import contextlib
import fcntl
import hashlib
import json
import os
import re
import sqlite3
import stat
import subprocess
import sys
import tempfile
import tomllib
from collections.abc import Callable, Iterator, Mapping, Sequence
from datetime import UTC, datetime, timedelta
from pathlib import Path
from typing import TYPE_CHECKING, Any, Final

from dreamference.admin.backup_error import BackupError

if TYPE_CHECKING:
    from dreamference.admin.fleet_transport import FleetTransport

FORMAT: Final[str] = "ragon-backup"
VERSION: Final[int] = 1
SALT_BYTES: Final[int] = 16
NONCE_BYTES: Final[int] = 12
SCRYPT_N: Final[int] = 2**15
SCRYPT_R: Final[int] = 8
SCRYPT_P: Final[int] = 1
MAX_SCRYPT_N: Final[int] = 2**17
MIN_PASSPHRASE: Final[int] = 8
MAX_BYTES: Final[int] = 512 * 1024 * 1024
MAX_LIST_VERIFY_BYTES: Final[int] = 64 * 1024 * 1024
HEADER_SCAN_BYTES: Final[int] = 8192
FILE_PATTERN: Final[re.Pattern[str]] = re.compile(r"^ragon-backup-\d{8}T\d{6}Z\.bak$")
TIME_PATTERN: Final[re.Pattern[str]] = re.compile(r"^([01]\d|2[0-3]):[0-5]\d$")
NODE_ID_PATTERN: Final[re.Pattern[str]] = re.compile(r"^[A-Za-z0-9][A-Za-z0-9-]{0,63}$")
WEEK: Final[str] = "week"
EVERY: Final[tuple[str, ...]] = ("day", WEEK)
WEEKDAYS: Final[tuple[str, ...]] = ("Mon", "Tue", "Wed", "Thu", "Fri", "Sat", "Sun")
KDF: Final[str] = "scrypt"
DATA: Final[str] = "data"
TIMEZONE: Final[str] = "UTC"
LINUX: Final[str] = "linux"
SQLITE_OK: Final[str] = "ok"
MIN_MOUNTINFO_LEFT: Final[int] = 5
MIN_MOUNTINFO_RIGHT: Final[int] = 2
MAX_R: Final[int] = 16
MAX_P: Final[int] = 4
SECTIONS: Final[tuple[str, ...]] = ("accounts", "settings")
OWN_NAME: Final[str] = "this-node"
UNIT_NAME: Final[str] = "ragon-admin-backup"
TIMER_UNIT: Final[str] = f"{UNIT_NAME}.timer"
SERVICE_UNIT: Final[str] = f"{UNIT_NAME}.service"
MOUNTINFO_PATH: Final[Path] = Path("/proc/self/mountinfo")
UNIT_QUOTED_CHARS: Final[str] = '"\\'
BACKUP_ACTIONS: Final[tuple[str, ...]] = (
    "backup.status",
    "backup.destinations",
    "backup.destination",
    "backup.set",
    "backup.now",
    "backup.restore",
)

MESSAGES: Final[dict[str, str]] = {
    "backup.passphrase_short": "The backup passphrase must be at least 8 characters.",
    "backup.not_listed": "That place is not one of the backup destinations.",
    "backup.replaced": "The backup share was unmounted or replaced.",
    "backup.no_destination": "No backup destination is set yet.",
    "backup.no_key": "This node holds no backup key yet; set the destination first.",
    "backup.bad_schedule": "The schedule is every day or every week, at a UTC time such as 02:30.",
    "backup.timer_failed": "The scheduled backup timer could not be started.",
    "backup.not_a_backup": "This is not a backup file.",
    "backup.name_mismatch": "The backup file's name does not match its recorded timestamp.",
    "backup.unknown": "That backup is not in the destination.",
    "backup.unknown_node": "This fleet does not know that node.",
    "backup.no_hop": "Another node's backups can only run through the primary's hop.",
    "backup.wrong_passphrase": "The passphrase is wrong or the file was changed.",
    "backup.need_passphrase": "This node does not hold the backup key; the passphrase is needed.",
    "backup.too_large": "The backup is too large.",
    "backup.written": "Backed up to {destination}: {file}.",
    "backup.restored": "Restored accounts and settings from {file} (created {created_at}).",
    "backup.failed": "The backup failed: {why}",
}

Applier = Callable[[bytes], None]


class AdminBackups:
    """Backup destination, key, schedule, run and restore for one node (and fleet ``backup.now``)."""

    def __init__(  # noqa: PLR0913 - tests inject mount, clock, timer and fleet seams
        self,
        home: Path | None = None,
        *,
        is_mount: Callable[[Path], bool] = os.path.ismount,
        mount_source: Callable[[Path], str | None] | None = None,
        clock: Callable[[], datetime] | None = None,
        systemctl: Callable[[Sequence[str]], int] | None = None,
        node_id: str | None = None,
        fleet_nodes: Callable[[], Sequence[str]] | None = None,
        transport: FleetTransport | None = None,
    ) -> None:
        """Bind the class to a home directory and optional test seams.

        Args:
            home: The user's home; the real one by default.
            is_mount: Tells whether a folder under a backup root is a mounted share.
            mount_source: Returns the mounted source identity for a resolved path, if any.
            clock: The current time (UTC); tests pass a fixed one.
            systemctl: Runs ``systemctl --user`` arguments and returns the exit code.
            node_id: Override of this node's id; read from ``node-id`` under ``home`` when absent.
            fleet_nodes: Known fleet node ids; read from paired node records when absent.
            transport: The primary's ``FleetTransport`` for reaching paired member nodes.
        """
        self.home = (home or Path.home()).resolve()
        self.is_mount = is_mount
        self.mount_source = mount_source or self._proc_mount_source
        self.clock = clock or (lambda: datetime.now(UTC))
        self.systemctl = systemctl or self.run_systemctl
        self._node_id = node_id
        self._fleet_nodes = fleet_nodes
        self.transport = transport

    # ---- places and mount identity ----------------------------------------------------------

    @property
    def state_dir(self) -> Path:
        """The node's backup state: the key file and the stored choices."""
        return self.home / ".local" / "share" / "dreamference" / "admin" / "backup"

    @property
    def own_folder(self) -> Path:
        """The node's own backup folder, always offered."""
        return self.home / ".local" / "share" / "dreamference" / "backups"

    @property
    def accounts_path(self) -> Path:
        """The account store."""
        return self.home / ".local" / "share" / "dreamference" / "accounts" / "accounts.db"

    @property
    def settings_path(self) -> Path:
        """The settings file."""
        return self.home / ".config" / "dreamference" / "config.toml"

    @property
    def unit_dir(self) -> Path:
        """The user's systemd unit directory under ``home``."""
        return self.home / ".config" / "systemd" / "user"

    def own_node_id(self) -> str:
        """This node's id from ``~/.config/dreamference/node-id``, or ``this-node`` when unset."""
        if self._node_id:
            return self._node_id
        try:
            raw = (self.home / ".config" / "dreamference" / "node-id").read_text(encoding="utf-8")
        except OSError:
            return OWN_NAME
        text = raw.strip()
        return text if NODE_ID_PATTERN.match(text) else OWN_NAME

    @staticmethod
    def _paired_node_id(entry: Path) -> str | None:
        try:
            doc = json.loads(entry.read_text(encoding="utf-8"))
        except (OSError, ValueError):
            return None
        candidate = doc.get("node_id") if isinstance(doc, dict) else None
        if isinstance(candidate, str) and NODE_ID_PATTERN.match(candidate):
            return candidate
        return None

    def known_nodes(self) -> list[str]:
        """The node ids ``backup.destinations`` and ``backup.now`` know on this node."""
        own = self.own_node_id()
        if self._fleet_nodes is not None:
            return list(dict.fromkeys([own, *self._fleet_nodes()]))
        paired: list[str] = []
        nodes_dir = self.home / ".config" / "dreamference" / "nodes"
        with contextlib.suppress(OSError):
            for entry in sorted(nodes_dir.glob("*.json")):
                candidate = self._paired_node_id(entry)
                if candidate is not None:
                    paired.append(candidate)
        return list(dict.fromkeys([own, *paired]))

    def roots(self) -> list[Path]:
        """The roots of mounted shares: ``[admin] backup_roots`` of the settings file."""
        try:
            data = tomllib.loads(self.settings_path.read_text(encoding="utf-8"))
        except (OSError, tomllib.TOMLDecodeError):
            return []
        raw = data.get("admin", {}).get("backup_roots", [])
        if not isinstance(raw, list):
            return []
        return [Path(item) for item in raw if isinstance(item, str) and Path(item).is_absolute()]

    @staticmethod
    def _plain(path: Path) -> bool:
        """True when the folder's last component is not a link out of its parent."""
        parent = path.parent.resolve()
        return path.is_dir() and not path.is_symlink() and path.resolve() == parent / path.name

    @staticmethod
    def _unescape_mountinfo(text: str) -> str:
        return (
            text.replace(r"\040", " ")
            .replace(r"\011", "\t")
            .replace(r"\012", "\n")
            .replace(r"\134", "\\")
        )

    @classmethod
    def _proc_mount_source(cls, resolved: Path) -> str | None:
        """The ``fstype:source:root`` of the mount whose mountpoint equals ``resolved``, if any."""
        target = str(resolved)
        found: str | None = None
        try:
            lines = MOUNTINFO_PATH.read_text(encoding="utf-8", errors="replace").splitlines()
        except OSError:
            return None
        for line in lines:
            left, sep, right = line.partition(" - ")
            if not sep:
                continue
            left_parts = left.split(" ")
            right_parts = right.split(" ")
            if len(left_parts) < MIN_MOUNTINFO_LEFT or len(right_parts) < MIN_MOUNTINFO_RIGHT:
                continue
            if cls._unescape_mountinfo(left_parts[4]) == target:
                root = cls._unescape_mountinfo(left_parts[3])
                fstype = cls._unescape_mountinfo(right_parts[0])
                source = cls._unescape_mountinfo(right_parts[1])
                found = f"{fstype}:{source}:{root}"
        return found

    def _mount_info(self, path: Path) -> dict[str, Any]:
        """Identity of a destination directory: resolved path, device, root inode and mount source."""
        resolved = path.resolve()
        info = resolved.stat()
        return {
            "path": str(resolved),
            "dev": info.st_dev,
            "ino": info.st_ino,
            "source": self.mount_source(resolved),
        }

    def places(self) -> dict[str, Path]:
        """The places a backup may go, by the plain name the picker shows.

        Returns:
            ``OWN_NAME`` for the node's own folder, then each mounted share directly under a backup
            root by its folder name (a repeated name or ``OWN_NAME`` is left out).
        """
        found = {OWN_NAME: self.own_folder}
        for root in self.roots():
            try:
                children = sorted(root.iterdir())
            except OSError:
                continue
            for child in children:
                if child.name not in found and self._plain(child) and self.is_mount(child):
                    found[child.name] = child
        return found

    def destinations(self) -> list[str]:
        """The names a backup may go to on this node (``backup.destinations``)."""
        return list(self.places())

    def destinations_for(self, node: str | None = None) -> dict[str, Any]:
        """Answer ``backup.destinations`` for ``node`` (this node or a paired member over the hop)."""
        own = self.own_node_id()
        target = own if not node else str(node)
        if target != OWN_NAME and target not in self.known_nodes():
            raise BackupError(MESSAGES["backup.unknown_node"])
        if target in (own, OWN_NAME):
            return {
                "summary": "backup.destinations",
                "fields": {"node": own, "items": self.destinations()},
            }
        if self.transport is None:
            raise BackupError(MESSAGES["backup.no_hop"])
        answer = dict(self.transport.run(target, "backup.destinations", {"node": target}))
        if not answer.get("ok"):
            raise BackupError(str(answer.get("summary") or MESSAGES["backup.no_hop"]))
        items = answer.get("fields", {}).get("items", [])
        return {"summary": "backup.destinations", "fields": {"node": target, "items": list(items)}}

    def check_destination(self, choice: str) -> Path:
        """Check a choice against the list as it is now.

        Args:
            choice: One name of ``destinations()``; a path is never one.

        Returns:
            The folder to write into.

        Raises:
            BackupError: The choice is not listed, or is not a plain folder any more.
        """
        path = self.places().get(choice) if isinstance(choice, str) else None
        if path is None:
            raise BackupError(MESSAGES["backup.not_listed"])
        if path == self.own_folder:
            path.mkdir(parents=True, exist_ok=True, mode=0o700)
        if not self._plain(path):
            raise BackupError(MESSAGES["backup.not_listed"])
        return path

    def check_stored_destination(self) -> Path:
        """Check that the stored destination is still listed and its share was not replaced."""
        state = self._state()
        choice = state.get("destination")
        if not choice or not isinstance(choice, str):
            raise BackupError(MESSAGES["backup.no_destination"])
        folder = self.check_destination(choice)
        expected = state.get("destination_mount")
        if choice == OWN_NAME:
            if isinstance(expected, dict) and expected.get("path") != str(folder.resolve()):
                raise BackupError(MESSAGES["backup.replaced"])
            return folder
        if not isinstance(expected, dict) or self._mount_info(folder) != expected:
            raise BackupError(MESSAGES["backup.replaced"])
        return folder

    # ---- the key ----------------------------------------------------------------------------

    @staticmethod
    def _derive(passphrase: str, salt: bytes, n: int, r: int, p: int) -> bytes:
        from cryptography.hazmat.primitives.kdf.scrypt import Scrypt

        return Scrypt(salt=salt, length=32, n=n, r=r, p=p).derive(passphrase.encode("utf-8"))

    @staticmethod
    def fingerprint(key: bytes) -> str:
        """A short name for a key that does not reveal it."""
        return hashlib.sha256(b"ragon-backup-key-id" + key).hexdigest()[:16]

    @property
    def _key_path(self) -> Path:
        return self.state_dir / "key.json"

    @property
    def _state_path(self) -> Path:
        return self.state_dir / "state.json"

    def _write_private(self, path: Path, data: bytes) -> None:
        """Write a file atomically with mode 0600."""
        path.parent.mkdir(parents=True, exist_ok=True, mode=0o700)
        fd, name = tempfile.mkstemp(dir=path.parent, prefix=".tmp-")
        try:
            os.fchmod(fd, 0o600)
            with os.fdopen(fd, "wb") as handle:
                handle.write(data)
            Path(name).replace(path)
        except BaseException:
            Path(name).unlink(missing_ok=True)
            raise

    def _save_key(self, key: bytes, salt: bytes) -> str:
        fp = self.fingerprint(key)
        doc = {
            "key": base64.b64encode(key).decode("ascii"),
            "salt": base64.b64encode(salt).decode("ascii"),
            "fingerprint": fp,
        }
        self._write_private(self._key_path, json.dumps(doc).encode("ascii"))
        return fp

    def held_key(self) -> tuple[bytes, bytes] | None:
        """The key this node holds, with the salt it came from, if any."""
        try:
            doc = json.loads(self._key_path.read_text(encoding="utf-8"))
            return base64.b64decode(doc["key"]), base64.b64decode(doc["salt"])
        except (OSError, ValueError, KeyError, TypeError):
            return None

    def _state(self) -> dict[str, Any]:
        try:
            doc = json.loads(self._state_path.read_text(encoding="utf-8"))
        except (OSError, ValueError):
            return {}
        return doc if isinstance(doc, dict) else {}

    def _save_state(self, state: Mapping[str, Any]) -> None:
        self._write_private(self._state_path, json.dumps(dict(state), sort_keys=True).encode())

    # ---- the choices and the systemd timer --------------------------------------------------

    def set_destination(self, choice: str, passphrase: str) -> dict[str, Any]:
        """Store the destination (with its mount identity) and keep the derived backup key.

        Args:
            choice: One entry of ``destinations()``.
            passphrase: The backup passphrase; never stored.

        Returns:
            ``{"summary", "fields"}``; the fields hold the destination and the key's fingerprint.

        Raises:
            BackupError: A short passphrase or a destination that is not listed.
        """
        if len(passphrase) < MIN_PASSPHRASE:
            raise BackupError(MESSAGES["backup.passphrase_short"])
        folder = self.check_destination(choice)
        mount = self._mount_info(folder)
        salt = os.urandom(SALT_BYTES)
        key = self._derive(passphrase, salt, SCRYPT_N, SCRYPT_R, SCRYPT_P)
        fp = self._save_key(key, salt)
        state = self._state()
        state["destination"] = choice
        state["destination_mount"] = mount
        self._save_state(state)
        return {
            "summary": f"{choice} · key {fp}",
            "fields": {"destination": choice, "fingerprint": fp},
        }

    @staticmethod
    def _unit_word(text: str) -> str:
        escaped = text.replace("%", "%%")
        if not any(ch.isspace() or ch in UNIT_QUOTED_CHARS for ch in escaped):
            return escaped
        return '"' + escaped.replace("\\", "\\\\").replace('"', '\\"') + '"'

    @classmethod
    def render_timer_units(
        cls, every: str, at: str, nxt: datetime, python_bin: str | None = None
    ) -> tuple[str, str]:
        """Render ``ragon-admin-backup.timer`` and ``ragon-admin-backup.service``."""
        exe = cls._unit_word(python_bin or sys.executable)
        day_prefix = f"{WEEKDAYS[nxt.astimezone(UTC).weekday()]} " if every == WEEK else ""
        calendar = f"{day_prefix}*-*-* {at}:00 UTC"
        timer = (
            f"[Unit]\nDescription=Ragon scheduled node backup ({every} at {at} UTC)\n\n"
            f"[Timer]\nOnCalendar={calendar}\nPersistent=true\n\n"
            "[Install]\nWantedBy=timers.target\n"
        )
        service = (
            "[Unit]\nDescription=Ragon scheduled node backup\n\n"
            "[Service]\nType=oneshot\n"
            f"ExecStart={exe} -m dreamference.admin.backups\n"
            "MemoryMax=512M\nMemorySwapMax=0\nNice=10\n"
        )
        return timer, service

    @classmethod
    def run_systemctl(cls, arguments: Sequence[str]) -> int:
        """Run ``systemctl --user`` on Linux; a no-op on platforms without systemd."""
        if sys.platform != LINUX:
            return 0
        env = dict(os.environ)
        runtime = f"/run/user/{os.getuid()}"
        if not env.get("XDG_RUNTIME_DIR") and Path(runtime).is_dir():
            env["XDG_RUNTIME_DIR"] = runtime
        try:
            proc = subprocess.run(
                ["systemctl", "--user", *arguments],
                capture_output=True,
                text=True,
                env=env,
                timeout=30,
                check=False,
            )
        except OSError:
            return 1
        return proc.returncode

    def _install_timer(self, every: str, at: str, nxt: datetime) -> None:
        timer, service = self.render_timer_units(every, at, nxt)
        self.unit_dir.mkdir(parents=True, exist_ok=True)
        (self.unit_dir / TIMER_UNIT).write_text(timer, encoding="utf-8")
        (self.unit_dir / SERVICE_UNIT).write_text(service, encoding="utf-8")
        for args in (["daemon-reload"], ["enable", "--now", TIMER_UNIT]):
            if self.systemctl(args) != 0:
                raise BackupError(MESSAGES["backup.timer_failed"])

    def set_schedule(self, every: str, at: str) -> dict[str, Any]:
        """Store the UTC schedule (``backup.set``) and arm the user timer."""
        if every not in EVERY or not isinstance(at, str) or not TIME_PATTERN.match(at):
            raise BackupError(MESSAGES["backup.bad_schedule"])
        now_utc = self.clock().astimezone(UTC)
        state = self._state()
        state["schedule"] = {"every": every, "at": at}
        state["since"] = now_utc.isoformat()
        self._save_state(state)
        nxt = self.next_run()
        assert nxt is not None
        self._install_timer(every, at, nxt)
        return {
            "summary": f"every {every} at {at} {TIMEZONE}",
            "fields": {
                "every": every,
                "at": at,
                "timezone": TIMEZONE,
                "next": nxt.isoformat(),
            },
        }

    def next_run(self) -> datetime | None:
        """When the scheduled run is next due (UTC), or None without a schedule."""
        state = self._state()
        schedule = state.get("schedule")
        if not isinstance(schedule, dict):
            return None
        try:
            parsed = datetime.fromisoformat(str(state.get("since")))
            since = parsed.astimezone(UTC) if parsed.tzinfo else parsed.replace(tzinfo=UTC)
            hour, minute = (int(part) for part in str(schedule["at"]).split(":"))
        except (ValueError, KeyError):
            return None
        due = since.replace(hour=hour, minute=minute, second=0, microsecond=0)
        step = timedelta(days=7 if schedule.get("every") == WEEK else 1)
        while due <= since:
            due += step
        return due

    # ---- status and lists -------------------------------------------------------------------

    def status(self) -> dict[str, Any]:
        """The last result, the next UTC run and the verified backup entries (``backup.status``)."""
        state = self._state()
        nxt = self.next_run()
        key = self.held_key()
        last = state.get("last") if isinstance(state.get("last"), dict) else None
        return {
            "summary": (last or {}).get("message", "No backup has run yet."),
            "fields": {
                "destination": state.get("destination", ""),
                "schedule": state.get("schedule"),
                "timezone": TIMEZONE,
                "next": nxt.isoformat() if nxt else "",
                "last": last,
                "fingerprint": self.fingerprint(key[0]) if key else "",
                "backups": self.backup_entries(),
            },
        }

    def backups(self, *, destination: str | None = None) -> list[str]:
        """The backup file names in the destination, newest first (``backup.list``)."""
        try:
            folder = (
                self.check_destination(destination)
                if destination is not None
                else self.check_stored_destination()
            )
            names = [p.name for p in folder.iterdir() if FILE_PATTERN.match(p.name)]
        except (BackupError, OSError):
            return []
        return sorted(names, reverse=True)

    def _peek_created_at(self, path: Path, name: str) -> str | None:
        """Read ``createdAt`` from a backup's header when no key is held yet, refusing mismatches."""
        try:
            raw = self._read_prefix(path, HEADER_SCAN_BYTES)
            file_match = re.search(rb'"file"\s*:\s*"([^"]+)"', raw)
            created_match = re.search(rb'"createdAt"\s*:\s*"([^"]+)"', raw)
            if not file_match or not created_match:
                return None
            header_file = file_match.group(1).decode("ascii")
            created_at = created_match.group(1).decode("ascii")
            stamped = datetime.fromisoformat(created_at)
            if stamped.tzinfo is None or header_file != name or self.file_name_for(stamped) != name:
                return None
        except (BackupError, OSError, ValueError):
            return None
        return created_at

    def backup_entries(self, *, destination: str | None = None) -> list[dict[str, Any]]:
        """Backups with their ``createdAt`` for the pick list (authenticated when the key is held)."""
        try:
            folder = (
                self.check_destination(destination)
                if destination is not None
                else self.check_stored_destination()
            )
            names = sorted(
                (p.name for p in folder.iterdir() if FILE_PATTERN.match(p.name)),
                reverse=True,
            )
        except (BackupError, OSError):
            return []
        held = self.held_key()
        entries: list[dict[str, Any]] = []
        for name in names:
            path = folder / name
            if held is not None:
                try:
                    blob = self._read_bounded(path, MAX_LIST_VERIFY_BYTES)
                    _, created_at, _, _ = self._open_verified(blob, None, expected_name=name)
                except BackupError:
                    continue
                entries.append({"file": name, "createdAt": created_at, "verified": True})
            else:
                created = self._peek_created_at(path, name)
                if created is not None:
                    entries.append({"file": name, "createdAt": created, "verified": False})
        return entries

    def lists(self) -> dict[str, list[str]]:
        """The picker lists the runner checks ``pick:`` values against."""
        return {
            "backup.destinations": self.destinations(),
            "backup.list": self.backups(),
            "node.list": self.known_nodes(),
        }

    # ---- the file ---------------------------------------------------------------------------

    @staticmethod
    def file_name_for(when: datetime) -> str:
        """The canonical backup file name for a UTC timestamp."""
        return f"ragon-backup-{when.astimezone(UTC).strftime('%Y%m%dT%H%M%SZ')}.bak"

    @staticmethod
    def _aad(header: Mapping[str, Any]) -> bytes:
        return json.dumps(dict(header), sort_keys=True, separators=(",", ":")).encode("ascii")

    @staticmethod
    def _read_prefix(path: Path, limit: int) -> bytes:
        flags = os.O_RDONLY | getattr(os, "O_NOFOLLOW", 0)
        try:
            fd = os.open(path, flags)
        except OSError as error:
            raise BackupError(MESSAGES["backup.not_a_backup"]) from error
        closed = False
        try:
            info = os.fstat(fd)
            if not stat.S_ISREG(info.st_mode):
                raise BackupError(MESSAGES["backup.not_a_backup"])
            if info.st_size > MAX_BYTES:
                raise BackupError(MESSAGES["backup.too_large"])
            closed = True
            with os.fdopen(fd, "rb") as handle:
                return handle.read(limit)
        finally:
            if not closed:
                with contextlib.suppress(OSError):
                    os.close(fd)

    @classmethod
    def _read_bounded(cls, path: Path, limit: int = MAX_BYTES) -> bytes:
        """Read a regular file up to ``limit`` bytes, checking ``fstat`` before allocating."""
        flags = os.O_RDONLY | getattr(os, "O_NOFOLLOW", 0)
        try:
            fd = os.open(path, flags)
        except OSError as error:
            raise BackupError(MESSAGES["backup.not_a_backup"]) from error
        closed = False
        try:
            info = os.fstat(fd)
            if not stat.S_ISREG(info.st_mode):
                raise BackupError(MESSAGES["backup.not_a_backup"])
            if info.st_size > limit:
                raise BackupError(MESSAGES["backup.too_large"])
            closed = True
            with os.fdopen(fd, "rb") as handle:
                blob = handle.read(limit + 1)
            if len(blob) > limit:
                raise BackupError(MESSAGES["backup.too_large"])
            return blob
        finally:
            if not closed:
                with contextlib.suppress(OSError):
                    os.close(fd)

    def collect(self) -> dict[str, bytes]:
        """Read the account store (a consistent snapshot) and the settings."""
        sections: dict[str, bytes] = {}
        if self.accounts_path.exists():
            with tempfile.TemporaryDirectory() as tmp:
                copy = Path(tmp) / "accounts.db"
                source = sqlite3.connect(f"file:{self.accounts_path}?mode=ro", uri=True)
                target = sqlite3.connect(copy)
                try:
                    source.backup(target)
                finally:
                    target.close()
                    source.close()
                sections["accounts"] = copy.read_bytes()
        if self.settings_path.exists():
            sections["settings"] = self.settings_path.read_bytes()
        return sections

    def seal(self, sections: Mapping[str, bytes], *, created_at: datetime | None = None) -> bytes:
        """Encrypt sections with the key this node holds, binding file name and ``createdAt`` in AAD.

        Raises:
            BackupError: No key is held, or the backup is over the size cap.
        """
        from cryptography.hazmat.primitives.ciphers.aead import AESGCM

        held = self.held_key()
        if held is None:
            raise BackupError(MESSAGES["backup.no_key"])
        key, salt = held
        stamped = (created_at or self.clock()).astimezone(UTC).replace(microsecond=0)
        created_iso = stamped.strftime("%Y-%m-%dT%H:%M:%SZ")
        file_name = self.file_name_for(stamped)
        plain = json.dumps(
            {
                "createdAt": created_iso,
                "file": file_name,
                "sections": {k: base64.b64encode(v).decode("ascii") for k, v in sections.items()},
            },
            sort_keys=True,
        ).encode("utf-8")
        nonce = os.urandom(NONCE_BYTES)
        header = {
            "format": FORMAT,
            "version": VERSION,
            "kdf": KDF,
            "n": SCRYPT_N,
            "r": SCRYPT_R,
            "p": SCRYPT_P,
            "salt": base64.b64encode(salt).decode("ascii"),
            "keyId": self.fingerprint(key),
            "nonce": base64.b64encode(nonce).decode("ascii"),
            "createdAt": created_iso,
            "file": file_name,
        }
        body = AESGCM(key).encrypt(nonce, plain, self._aad(header))
        out = json.dumps({**header, "data": base64.b64encode(body).decode("ascii")}).encode("ascii")
        if len(out) > MAX_BYTES:
            raise BackupError(MESSAGES["backup.too_large"])
        return out

    @classmethod
    def _parse_header(
        cls, blob: bytes
    ) -> tuple[dict[str, Any], bytes, bytes, bytes, int, int, int, str, str, str]:
        try:
            doc = json.loads(blob)
            if not isinstance(doc, dict):
                raise TypeError("root")
            if doc["format"] != FORMAT or doc["version"] != VERSION or doc["kdf"] != KDF:
                raise KeyError("format")
            header = {k: doc[k] for k in doc if k != DATA}
            salt = base64.b64decode(doc["salt"], validate=True)
            nonce = base64.b64decode(doc["nonce"], validate=True)
            body = base64.b64decode(doc[DATA], validate=True)
            if len(salt) != SALT_BYTES or len(nonce) != NONCE_BYTES:
                raise ValueError("lengths")
            n, r, p = doc["n"], doc["r"], doc["p"]
            if not all(isinstance(v, int) and not isinstance(v, bool) for v in (n, r, p)):
                raise TypeError("cost")
            if not (
                2**10 <= n <= MAX_SCRYPT_N
                and (n & (n - 1)) == 0
                and 1 <= r <= MAX_R
                and 1 <= p <= MAX_P
            ):
                raise ValueError("cost")
            key_id = doc["keyId"]
            created_at = doc["createdAt"]
            file_name = doc["file"]
            if not all(isinstance(s, str) and s for s in (key_id, created_at, file_name)):
                raise TypeError("meta")
            stamped = datetime.fromisoformat(created_at)
            if stamped.tzinfo is None or cls.file_name_for(stamped) != file_name:
                raise ValueError("stamp")
        except (ValueError, KeyError, TypeError) as error:
            raise BackupError(MESSAGES["backup.not_a_backup"]) from error
        return header, salt, nonce, body, n, r, p, key_id, created_at, file_name

    def _open_verified(
        self,
        blob: bytes,
        passphrase: str | None,
        *,
        expected_name: str | None = None,
    ) -> tuple[dict[str, bytes], str, bytes, bytes]:
        from cryptography.exceptions import InvalidTag
        from cryptography.hazmat.primitives.ciphers.aead import AESGCM

        header, salt, nonce, body, n, r, p, key_id, created_at, file_name = self._parse_header(blob)
        if expected_name is not None and file_name != expected_name:
            raise BackupError(MESSAGES["backup.name_mismatch"])
        if passphrase:
            try:
                key = self._derive(passphrase, salt, n, r, p)
            except (ValueError, OverflowError, MemoryError) as error:
                raise BackupError(MESSAGES["backup.not_a_backup"]) from error
        else:
            held = self.held_key()
            if held is None or self.fingerprint(held[0]) != key_id:
                raise BackupError(MESSAGES["backup.need_passphrase"])
            key = held[0]
        try:
            plain = AESGCM(key).decrypt(nonce, body, self._aad(header))
            payload = json.loads(plain)
            if payload.get("createdAt") != created_at or payload.get("file") != file_name:
                raise ValueError("meta")
            raw = payload["sections"]
            sections = {
                name: base64.b64decode(value, validate=True)
                for name, value in raw.items()
                if name in SECTIONS
            }
        except (InvalidTag, ValueError, KeyError, TypeError) as error:
            raise BackupError(MESSAGES["backup.wrong_passphrase"]) from error
        return sections, created_at, key, salt

    def open(
        self, blob: bytes, passphrase: str | None, *, expected_name: str | None = None
    ) -> dict[str, bytes]:
        """Decrypt a backup and return its sections.

        A given passphrase is always used and checked; without one the held key is used when it is
        the file's own. A wrong passphrase and a changed file are not told apart.

        Raises:
            BackupError: Not a backup, mismatched file name, missing or wrong passphrase.
        """
        sections, _, _, _ = self._open_verified(blob, passphrase, expected_name=expected_name)
        return sections

    # ---- run, schedule tick and restore -----------------------------------------------------

    def _record(self, ok: bool, message: str, **extra: object) -> None:
        state = self._state()
        now = self.clock().astimezone(UTC)
        state["last"] = {"at": now.isoformat(), "ok": ok, "message": message, **extra}
        state["since"] = now.isoformat()
        self._save_state(state)

    @contextlib.contextmanager
    def _run_lock(self) -> Iterator[None]:
        self.state_dir.mkdir(parents=True, exist_ok=True, mode=0o700)
        fd = os.open(self.state_dir / ".run.lock", os.O_RDWR | os.O_CREAT, 0o600)
        try:
            fcntl.flock(fd, fcntl.LOCK_EX)
            yield
        finally:
            os.close(fd)

    def run(self, *, scheduled: bool = False) -> dict[str, Any]:
        """Back up this node now, or as the schedule asks.

        The stored destination and its mount identity are checked again first, so an unmounted or
        replaced share is refused. The result, good or bad, is kept as the last result.

        Returns:
            ``{"ok", "summary", "fields"}``; never raises for a refusal or a write failure.
        """
        with self._run_lock():
            try:
                choice = self._state().get("destination")
                if not choice:
                    raise BackupError(MESSAGES["backup.no_destination"])
                folder = self.check_stored_destination()
                stamped = self.clock().astimezone(UTC).replace(microsecond=0)
                name = self.file_name_for(stamped)
                blob = self.seal(self.collect(), created_at=stamped)
                self._write_private(folder / name, blob)
            except (BackupError, OSError, sqlite3.Error) as error:
                why = (
                    str(error)
                    if isinstance(error, BackupError)
                    else "the folder could not be written"
                )
                message = MESSAGES["backup.failed"].format(why=why)
                self._record(False, message, scheduled=scheduled)
                return {"ok": False, "summary": message, "fields": {}}
            message = MESSAGES["backup.written"].format(destination=choice, file=name)
            self._record(True, message, scheduled=scheduled, file=name, bytes=len(blob))
            return {"ok": True, "summary": message, "fields": {"file": name, "bytes": len(blob)}}

    def run_nodes(self, nodes: Sequence[str] | None = None) -> dict[str, Any]:
        """Back up the requested nodes, or every known node by default (``backup.now``)."""
        from dreamference.admin.fleet import Fleet

        known = self.known_nodes()
        own = self.own_node_id()
        targets = list(dict.fromkeys(nodes)) if nodes else known
        if any(target not in known for target in targets):
            raise BackupError(MESSAGES["backup.unknown_node"])
        results: list[dict[str, Any]] = []
        for target in targets:
            if target in (own, OWN_NAME):
                local = self.run()
                results.append(
                    {
                        "node": target,
                        "ok": bool(local["ok"]),
                        "summary": str(local["summary"]),
                        **local.get("fields", {}),
                    }
                )
            elif self.transport is None:
                results.append({"node": target, "ok": False, "summary": MESSAGES["backup.no_hop"]})
            else:
                step = Fleet.step(self.transport, target, "backup.now", {"nodes": [target]})
                results.append(dict(step))
            sys.stdout.write(f"{target}: {results[-1]['summary']}\n")
        all_ok = all(item["ok"] for item in results)
        if len(results) == 1:
            summary = results[0]["summary"]
            fields: dict[str, Any] = {
                k: v for k, v in results[0].items() if k not in ("node", "ok", "summary")
            }
            fields["results"] = results
        else:
            done = sum(1 for item in results if item["ok"])
            summary = f"{done} of {len(results)} nodes backed up."
            fields = {"results": results}
        return {"ok": all_ok, "summary": summary, "fields": fields}

    def due(self) -> bool:
        """True when the schedule asks for a run by now."""
        nxt = self.next_run()
        return nxt is not None and nxt <= self.clock().astimezone(UTC)

    def tick(self) -> dict[str, Any] | None:
        """Run a scheduled backup if one is due by ``clock()``; return None otherwise."""
        if not self.due():
            return None
        return self.run(scheduled=True)

    def _restore_accounts(self, data: bytes) -> None:
        """Copy the decrypted SQLite database into ``accounts_path`` while keeping its inode."""
        with tempfile.TemporaryDirectory() as tmp:
            staged = Path(tmp) / "accounts.db"
            self._write_private(staged, data)
            try:
                with contextlib.closing(
                    sqlite3.connect(f"file:{staged}?mode=ro", uri=True)
                ) as check_conn:
                    verdict = check_conn.execute("PRAGMA quick_check").fetchone()
                if not verdict or verdict[0] != SQLITE_OK:
                    raise BackupError(MESSAGES["backup.not_a_backup"])
                self.accounts_path.parent.mkdir(parents=True, exist_ok=True, mode=0o700)
                os.close(os.open(self.accounts_path, os.O_CREAT | os.O_RDWR, 0o600))
                self.accounts_path.chmod(0o600)
                with (
                    contextlib.closing(sqlite3.connect(staged)) as src,
                    contextlib.closing(sqlite3.connect(self.accounts_path)) as dst,
                ):
                    src.backup(dst)
            except sqlite3.Error as error:
                raise BackupError(MESSAGES["backup.not_a_backup"]) from error

    def restore(
        self,
        name: str,
        passphrase: str | None,
        appliers: Mapping[str, Applier] | None = None,
        *,
        destination: str | None = None,
    ) -> dict[str, Any]:
        """Restore accounts and settings from a backup (``backup.restore``).

        The file size is checked before reading, and the file is authenticated and decrypted whole
        (with its file name bound to ``createdAt``) before anything is written. When restoring with
        a passphrase on a node that holds no key yet, the derived key is kept for future backups.

        Args:
            name: A file name from ``backups()``; never a path.
            passphrase: The backup passphrase, or None when this node holds the key.
            appliers: Section name to a writer; the account store and the settings file by default.
            destination: Optional destination name when restoring onto a fresh node (RQ-25.1).

        Raises:
            BackupError: Unlisted or oversized backup, mismatched name, wrong/missing passphrase.
        """
        listed = self.backups(destination=destination)
        if name not in listed:
            raise BackupError(MESSAGES["backup.unknown"])
        folder = (
            self.check_destination(destination)
            if destination is not None
            else self.check_stored_destination()
        )
        blob = self._read_bounded(folder / name, MAX_BYTES)
        sections, created_at, key, salt = self._open_verified(blob, passphrase, expected_name=name)
        writers = dict(appliers) if appliers is not None else self._default_appliers()
        done = [section for section in SECTIONS if section in sections]
        for section in done:
            writers[section](sections[section])
        key_kept = False
        if passphrase and self.held_key() is None:
            self._save_key(key, salt)
            key_kept = True
        if destination is not None and not self._state().get("destination"):
            state = self._state()
            state["destination"] = destination
            state["destination_mount"] = self._mount_info(folder)
            self._save_state(state)
        return {
            "summary": MESSAGES["backup.restored"].format(file=name, created_at=created_at),
            "fields": {
                "restored": done,
                "file": name,
                "createdAt": created_at,
                "keyKept": key_kept,
            },
        }

    def _default_appliers(self) -> dict[str, Applier]:
        return {
            "accounts": self._restore_accounts,
            "settings": lambda data: self._write_private(self.settings_path, data),
        }

    # ---- the runner's side ------------------------------------------------------------------

    def _now(self, inputs: Mapping[str, Any]) -> dict[str, Any]:
        raw_nodes = inputs.get("nodes")
        nodes = [str(item) for item in raw_nodes] if isinstance(raw_nodes, list) else None
        result = self.run_nodes(nodes)
        if not result["ok"]:
            raise BackupError(result["summary"])
        return result

    def handlers(self) -> dict[str, Callable[[Mapping[str, Any]], dict[str, Any]]]:
        """Result functions for the runner's ``HANDLERS``, one per backup action."""

        def guarded(call: Callable[[Mapping[str, Any]], dict[str, Any]]):
            def wrapper(inputs: Mapping[str, Any]) -> dict[str, Any]:
                try:
                    return call(inputs)
                except BackupError as error:
                    sys.stdout.write(f"{error}\n")
                    return {"ok": False, "summary": str(error), "fields": {}}

            return wrapper

        return {
            "backup.status": lambda _inputs: self.status(),
            "backup.destinations": guarded(
                lambda i: self.destinations_for(str(i["node"]) if i.get("node") else None)
            ),
            "backup.destination": guarded(
                lambda i: self.set_destination(str(i["destination"]), str(i["passphrase"]))
            ),
            "backup.set": guarded(lambda i: self.set_schedule(str(i["every"]), str(i["at"]))),
            "backup.now": guarded(self._now),
            "backup.restore": guarded(
                lambda i: self.restore(str(i["backup"]), str(i.get("passphrase") or "") or None)
            ),
        }

    @classmethod
    def runner_handlers(cls) -> dict[str, Callable[[Mapping[str, Any]], dict[str, Any]]]:
        """Handlers registered on ``AdminRunner.HANDLERS``; each binds ``Path.home()`` at call time."""

        def make(action_name: str) -> Callable[[Mapping[str, Any]], dict[str, Any]]:
            return lambda inputs: cls().handlers()[action_name](inputs)

        return {name: make(name) for name in BACKUP_ACTIONS}

    @classmethod
    def main(cls) -> int:
        """Entrypoint for ``ragon-admin-backup.service``: run a scheduled backup when due."""
        outcome = cls().tick()
        if outcome is None:
            return 0
        sys.stdout.write(f"{outcome['summary']}\n")
        return 0 if outcome["ok"] else 1


if __name__ == "__main__":  # pragma: no cover - invoked by ragon-admin-backup.service
    raise SystemExit(AdminBackups.main())
