"""Backups of a node (Admin row A40): the encrypted backup, its key, the destination and the schedule.

A backup holds the account store and the settings, so every file is encrypted (AES-256-GCM) with a
key scrypt derives from the backup passphrase that ``backup.destination`` asks for. The node keeps
the derived key in a ``0600`` file in its state directory and never the passphrase; restoring on a
node that does not hold the key asks for the passphrase. Nothing in a file is readable without it.

A backup goes only to a place ``backup.destinations`` lists, and that list is checked again when
each backup (a scheduled one included) starts, so a share that was unmounted or replaced is refused
rather than written. The list holds plain names, never paths: a typed path, ``..`` or a link out of the root
is never in it.

Everything lives under the ``home`` the class is built with, so tests use a temporary one. User-facing
text is in ``MESSAGES`` (English source; the keys move to the translation table in one step).
"""

import base64
import hashlib
import json
import os
import re
import sqlite3
import sys
import tempfile
import tomllib
from collections.abc import Callable, Mapping
from datetime import UTC, datetime, timedelta
from pathlib import Path
from typing import Any, Final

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
FILE_PATTERN: Final[re.Pattern[str]] = re.compile(r"^ragon-backup-\d{8}T\d{6}Z\.bak$")
TIME_PATTERN: Final[re.Pattern[str]] = re.compile(r"^([01]\d|2[0-3]):[0-5]\d$")
WEEK: Final[str] = "week"
EVERY: Final[tuple[str, ...]] = ("day", WEEK)
KDF: Final[str] = "scrypt"
DATA: Final[str] = "data"
MAX_R: Final[int] = 16
MAX_P: Final[int] = 4
SECTIONS: Final[tuple[str, ...]] = ("accounts", "settings")
OWN_NAME: Final[str] = "this-node"

MESSAGES: Final[dict[str, str]] = {
    "backup.passphrase_short": "The backup passphrase must be at least 8 characters.",
    "backup.not_listed": "That place is not one of the backup destinations.",
    "backup.no_destination": "No backup destination is set yet.",
    "backup.no_key": "This node holds no backup key yet; set the destination first.",
    "backup.bad_schedule": "The schedule is every day or every week, at a time such as 02:30.",
    "backup.not_a_backup": "This is not a backup file.",
    "backup.unknown": "That backup is not in the destination.",
    "backup.wrong_passphrase": "The passphrase is wrong or the file was changed.",
    "backup.need_passphrase": "This node does not hold the backup key; the passphrase is needed.",
    "backup.too_large": "The backup is too large.",
    "backup.written": "Backed up to {destination}: {file}.",
    "backup.restored": "Restored accounts and settings from {file}.",
    "backup.failed": "The backup failed: {why}",
}

Applier = Callable[[bytes], None]


class BackupError(ValueError):
    """A refusal with a sentence the admin can read; it never names a secret."""


class AdminBackups:
    """Backup destination, key, schedule, run and restore for one node."""

    def __init__(
        self,
        home: Path | None = None,
        *,
        is_mount: Callable[[Path], bool] = os.path.ismount,
        clock: Callable[[], datetime] | None = None,
    ) -> None:
        """Bind the class to a home directory.

        Args:
            home: The user's home; the real one by default.
            is_mount: Tells whether a folder under a backup root is a mounted share.
            clock: The current time (UTC); tests pass a fixed one.
        """
        self.home = (home or Path.home()).resolve()
        self.is_mount = is_mount
        self.clock = clock or (lambda: datetime.now(UTC))

    # ---- places -----------------------------------------------------------------------------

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
        return path.is_dir() and path.resolve() == parent / path.name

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
        """The names a backup may go to (``backup.destinations``)."""
        return list(self.places())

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
            with os.fdopen(fd, "wb") as handle:
                handle.write(data)
            Path(name).chmod(0o600)
            Path(name).replace(path)
        except BaseException:
            Path(name).unlink(missing_ok=True)
            raise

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

    # ---- the choices ------------------------------------------------------------------------

    def set_destination(self, choice: str, passphrase: str) -> dict[str, Any]:
        """Store the destination and derive and keep the backup key (``backup.destination``).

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
        self.check_destination(choice)
        salt = os.urandom(SALT_BYTES)
        key = self._derive(passphrase, salt, SCRYPT_N, SCRYPT_R, SCRYPT_P)
        doc = {
            "key": base64.b64encode(key).decode("ascii"),
            "salt": base64.b64encode(salt).decode("ascii"),
            "fingerprint": self.fingerprint(key),
        }
        self._write_private(self._key_path, json.dumps(doc).encode())
        state = self._state()
        state["destination"] = choice
        self._save_state(state)
        return {
            "summary": f"{choice} · key {doc['fingerprint']}",
            "fields": {"destination": choice, "fingerprint": doc["fingerprint"]},
        }

    def set_schedule(self, every: str, at: str) -> dict[str, Any]:
        """Store the schedule (``backup.set``); the destination is not an input here."""
        if every not in EVERY or not isinstance(at, str) or not TIME_PATTERN.match(at):
            raise BackupError(MESSAGES["backup.bad_schedule"])
        state = self._state()
        state["schedule"] = {"every": every, "at": at}
        state["since"] = self.clock().isoformat()
        self._save_state(state)
        nxt = self.next_run()
        return {
            "summary": f"every {every} at {at}",
            "fields": {"every": every, "at": at, "next": nxt.isoformat() if nxt else ""},
        }

    def next_run(self) -> datetime | None:
        """When the scheduled run is next due, or None without a schedule."""
        state = self._state()
        schedule = state.get("schedule")
        if not isinstance(schedule, dict):
            return None
        try:
            since = datetime.fromisoformat(str(state.get("since")))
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
        """The last result and the next run (``backup.status``)."""
        state = self._state()
        nxt = self.next_run()
        key = self.held_key()
        last = state.get("last") if isinstance(state.get("last"), dict) else None
        return {
            "summary": (last or {}).get("message", "No backup has run yet."),
            "fields": {
                "destination": state.get("destination", ""),
                "schedule": state.get("schedule"),
                "next": nxt.isoformat() if nxt else "",
                "last": last,
                "fingerprint": self.fingerprint(key[0]) if key else "",
            },
        }

    def backups(self) -> list[str]:
        """The backup files in the stored destination, newest first (``backup.list``)."""
        destination = self._state().get("destination")
        if not destination:
            return []
        try:
            folder = self.check_destination(str(destination))
            names = [p.name for p in folder.iterdir() if FILE_PATTERN.match(p.name)]
        except (BackupError, OSError):
            return []
        return sorted(names, reverse=True)

    def lists(self) -> dict[str, list[str]]:
        """The picker lists the runner checks ``pick:`` values against."""
        return {"backup.destinations": self.destinations(), "backup.list": self.backups()}

    # ---- the file ---------------------------------------------------------------------------

    @staticmethod
    def _aad(header: Mapping[str, Any]) -> bytes:
        return json.dumps(dict(header), sort_keys=True, separators=(",", ":")).encode("ascii")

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

    def seal(self, sections: Mapping[str, bytes]) -> bytes:
        """Encrypt sections with the key this node holds.

        Raises:
            BackupError: No key is held, or the backup is over the size cap.
        """
        from cryptography.hazmat.primitives.ciphers.aead import AESGCM

        held = self.held_key()
        if held is None:
            raise BackupError(MESSAGES["backup.no_key"])
        key, salt = held
        plain = json.dumps(
            {
                "createdAt": self.clock().isoformat(),
                "sections": {k: base64.b64encode(v).decode("ascii") for k, v in sections.items()},
            },
            sort_keys=True,
        ).encode("utf-8")
        nonce = os.urandom(NONCE_BYTES)
        header = {
            "format": FORMAT,
            "version": VERSION,
            "kdf": "scrypt",
            "n": SCRYPT_N,
            "r": SCRYPT_R,
            "p": SCRYPT_P,
            "salt": base64.b64encode(salt).decode("ascii"),
            "keyId": self.fingerprint(key),
            "nonce": base64.b64encode(nonce).decode("ascii"),
        }
        body = AESGCM(key).encrypt(nonce, plain, self._aad(header))
        out = json.dumps({**header, "data": base64.b64encode(body).decode("ascii")}).encode("ascii")
        if len(out) > MAX_BYTES:
            raise BackupError(MESSAGES["backup.too_large"])
        return out

    def open(self, blob: bytes, passphrase: str | None) -> dict[str, bytes]:
        """Decrypt a backup and return its sections.

        A given passphrase is always used and checked; without one the held key is used when it is
        the file's own. A wrong passphrase and a changed file are not told apart.

        Raises:
            BackupError: Not a backup, no key or passphrase, or a wrong passphrase.
        """
        from cryptography.exceptions import InvalidTag
        from cryptography.hazmat.primitives.ciphers.aead import AESGCM

        try:
            doc = json.loads(blob)
            if doc["format"] != FORMAT or doc["version"] != VERSION or doc["kdf"] != KDF:
                raise KeyError("format")
            header = {k: doc[k] for k in doc if k != DATA}
            salt = base64.b64decode(doc["salt"], validate=True)
            nonce = base64.b64decode(doc["nonce"], validate=True)
            body = base64.b64decode(doc[DATA], validate=True)
            n, r, p = int(doc["n"]), int(doc["r"]), int(doc["p"])
            if not (2**10 <= n <= MAX_SCRYPT_N and 1 <= r <= MAX_R and 1 <= p <= MAX_P):
                raise KeyError("cost")
            key_id = str(doc["keyId"])
        except (ValueError, KeyError, TypeError) as error:
            raise BackupError(MESSAGES["backup.not_a_backup"]) from error
        if passphrase:
            key = self._derive(passphrase, salt, n, r, p)
        else:
            held = self.held_key()
            if held is None or self.fingerprint(held[0]) != key_id:
                raise BackupError(MESSAGES["backup.need_passphrase"])
            key = held[0]
        try:
            plain = AESGCM(key).decrypt(nonce, body, self._aad(header))
            raw = json.loads(plain)["sections"]
            return {
                name: base64.b64decode(value, validate=True)
                for name, value in raw.items()
                if name in SECTIONS
            }
        except (InvalidTag, ValueError, KeyError, TypeError) as error:
            raise BackupError(MESSAGES["backup.wrong_passphrase"]) from error

    # ---- run and restore --------------------------------------------------------------------

    def _record(self, ok: bool, message: str, **extra: object) -> None:
        state = self._state()
        now = self.clock()
        state["last"] = {"at": now.isoformat(), "ok": ok, "message": message, **extra}
        state["since"] = now.isoformat()
        self._save_state(state)

    def run(self, *, scheduled: bool = False) -> dict[str, Any]:
        """Back up now (``backup.now``), or as the schedule asks.

        The stored destination is checked against the list again first, so an unmounted or replaced
        share is refused. The result, good or bad, is kept as the last result.

        Returns:
            ``{"ok", "summary", "fields"}``; never raises for a refusal or a write failure.
        """
        try:
            choice = self._state().get("destination")
            if not choice:
                raise BackupError(MESSAGES["backup.no_destination"])
            folder = self.check_destination(str(choice))
            blob = self.seal(self.collect())
            name = f"ragon-backup-{self.clock().strftime('%Y%m%dT%H%M%SZ')}.bak"
            self._write_private(folder / name, blob)
        except (BackupError, OSError, sqlite3.Error) as error:
            why = (
                str(error) if isinstance(error, BackupError) else "the folder could not be written"
            )
            message = MESSAGES["backup.failed"].format(why=why)
            self._record(False, message, scheduled=scheduled)
            return {"ok": False, "summary": message, "fields": {}}
        message = MESSAGES["backup.written"].format(destination=choice, file=name)
        self._record(True, message, scheduled=scheduled, file=name, bytes=len(blob))
        return {"ok": True, "summary": message, "fields": {"file": name, "bytes": len(blob)}}

    def due(self) -> bool:
        """True when the schedule asks for a run by now."""
        nxt = self.next_run()
        return nxt is not None and nxt <= self.clock()

    def restore(
        self, name: str, passphrase: str | None, appliers: Mapping[str, Applier] | None = None
    ) -> dict[str, Any]:
        """Restore accounts and settings from a backup (``backup.restore``).

        The file is decrypted whole before anything is written, so a wrong passphrase changes
        nothing.

        Args:
            name: A file name from ``backups()``; never a path.
            passphrase: The backup passphrase, or None when this node holds the key.
            appliers: Section name to a writer; the account store and the settings file by default.

        Raises:
            BackupError: An unlisted backup, a wrong or missing passphrase, a damaged file.
        """
        if name not in self.backups():
            raise BackupError(MESSAGES["backup.unknown"])
        folder = self.check_destination(str(self._state()["destination"]))
        sections = self.open((folder / name).read_bytes(), passphrase)
        writers = dict(appliers) if appliers is not None else self._default_appliers()
        done = [section for section in SECTIONS if section in sections]
        for section in done:
            writers[section](sections[section])
        return {
            "summary": MESSAGES["backup.restored"].format(file=name),
            "fields": {"restored": done},
        }

    def _default_appliers(self) -> dict[str, Applier]:
        return {
            "accounts": lambda data: self._write_private(self.accounts_path, data),
            "settings": lambda data: self._write_private(self.settings_path, data),
        }

    # ---- the runner's side ------------------------------------------------------------------

    def _now(self, _inputs: Mapping[str, Any]) -> dict[str, Any]:
        result = self.run()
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
                    raise SystemExit(1) from None

            return wrapper

        def listing(name: str):
            return lambda _inputs: {"summary": name, "fields": {"items": self.lists()[name]}}

        return {
            "backup.status": lambda _inputs: self.status(),
            "backup.destinations": listing("backup.destinations"),
            "backup.destination": guarded(
                lambda i: self.set_destination(str(i["destination"]), str(i["passphrase"]))
            ),
            "backup.set": guarded(lambda i: self.set_schedule(str(i["every"]), str(i["at"]))),
            "backup.now": guarded(self._now),
            "backup.restore": guarded(
                lambda i: self.restore(str(i["backup"]), str(i.get("passphrase") or "") or None)
            ),
        }
