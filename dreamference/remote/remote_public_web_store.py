"""Where the public page's certificates, keys and ACME account live on the node (PW-23).

`~/.config/dreamference/web-public/` (mode 0700, owned by the user), one folder per authority
(`production`, `staging`) so a staging certificate can never be served in place of a real one by
mistake, and under it one folder per served name::

    <root>/acme-challenge/<token>        the HTTP-01 answers `ragon web` serves on port 80 (PW-12)
    <root>/<env>/account.key             the ACME account key (PEM, 0600)
    <root>/<env>/<name>/serving.pem      the private key, then the certificate chain (0600)
    <root>/<env>/<name>/state.json       dates and flags, no secret (0600)

The key and the chain are one file, replaced by one rename, so `ragon web` reading it while a
renewal lands sees the old pair or the new pair, never a key with the other certificate. Every file
is created with its final mode (never written wide and narrowed after) and an existing file or
folder with a wider mode, another owner or a symlink in its place is refused.
"""

import hashlib
import json
import os
import re
import secrets
import shutil
import stat
from collections.abc import Iterator
from contextlib import contextmanager
from pathlib import Path
from typing import Any, Final

from dreamference.config.file_lock import FileLock
from dreamference.remote.remote_public_route_error import PublicRouteError

ROOT: Final[str] = "~/.config/dreamference/web-public"
ENVIRONMENTS: Final[tuple[str, ...]] = ("production", "staging")
SERVING: Final[str] = "serving.pem"
STATE: Final[str] = "state.json"
ACCOUNT: Final[str] = "account.key"
CHALLENGES: Final[str] = "acme-challenge"
NAMES: Final[str] = "names.json"
NAMES_LOCK: Final[str] = "names.lock"
# The per-account internet bar (PW-6), read by the node's sign-in for every request
# (`ragon-rs/web/src/public_front.rs` DENIED): no file bars nobody, an unreadable one bars everyone.
DENIED: Final[str] = "denied.json"
STATE_LOCK: Final[str] = "state.lock"
DENIED_LOCK: Final[str] = "denied.lock"
# Requests to lift a lockout, one empty file per account (`public_signin::UNLOCKS`).
UNLOCKS: Final[str] = "unlock"
# The sign-in's account key (`public_limits::name_key`): trimmed, lower case, 64 characters at most.
NAME_KEY_CHARS: Final[int] = 64
PENDING: Final[str] = "acme-pending"
PARENT: Final[str] = ".."
MAX_NAME: Final[int] = 253
MAX_LABEL: Final[int] = 63
DIR_MODE: Final[int] = 0o700
FILE_MODE: Final[int] = 0o600
MAX_FILE: Final[int] = 256 * 1024
GROUP_OTHER: Final[int] = 0o077
LABEL: Final[re.Pattern[str]] = re.compile(r"[a-z0-9](?:[a-z0-9-]*[a-z0-9])?")
TOKEN: Final[re.Pattern[str]] = re.compile(r"[A-Za-z0-9_-]{1,128}")
STATE_FIELDS: Final[tuple[str, ...]] = (
    "name",
    "not_before",
    "not_after",
    "issued_at",
    "renewal_failed",
    "last_error",
    "last_notice",
    "caa_fault",
    "caa_unread",
    "caa_notice",
    "caa_ok",
)


def valid_name(name: str) -> bool:
    """Whether `name` is a lowercase host name of letters, digits, hyphens and dots (not an address)."""
    if not name or len(name) > MAX_NAME or name != name.strip().lower():
        return False
    labels = name.split(".")
    if not all(len(label) <= MAX_LABEL and LABEL.fullmatch(label) for label in labels):
        return False
    return not all(label.isdigit() for label in labels)


class PublicWebStore:
    """One node's certificate folders; `root` is overridable for tests."""

    def __init__(self, root: Path | None = None) -> None:
        """Takes the default root under the user's home when none is given."""
        self.root: Path = (root or Path(ROOT)).expanduser()

    # -- paths ------------------------------------------------------------------------------------

    def folder(self, name: str, *, staging: bool) -> Path:
        """The folder of one name under one authority; refuses an invalid name."""
        if not valid_name(name):
            raise PublicRouteError(f"not a usable public name: {name!r}")
        return self.root / ("staging" if staging else "production") / name

    def challenge_folder(self) -> Path:
        """Where the HTTP-01 answers are written."""
        return self.root / CHALLENGES

    # -- folders and files ------------------------------------------------------------------------

    def _private_dir(self, path: Path) -> Path:
        """Creates `path` (and parents under the root) at 0700; refuses a symlink, another owner or a wider mode."""
        self.root.parent.mkdir(parents=True, exist_ok=True)
        folders = [self.root]
        for part in self._parts(path):
            folders.append(folders[-1] / part)
        for folder in folders:
            if not folder.is_symlink() and not folder.exists():
                folder.mkdir(mode=DIR_MODE, exist_ok=True)
            self._check(folder, directory=True)
        return path

    def _parts(self, path: Path) -> list[str]:
        """The folder names from the root down to `path`; refuses a path outside the root."""
        try:
            relative = path.relative_to(self.root)
        except ValueError as error:
            raise PublicRouteError(f"{path} is outside the certificate folder") from error
        if PARENT in relative.parts:
            raise PublicRouteError(f"{path} is outside the certificate folder")
        return list(relative.parts)

    @staticmethod
    def _check(path: Path, *, directory: bool) -> None:
        """Raises when `path` is a symlink, owned by someone else or open to group or others."""
        PublicWebStore._check_info(path, path.lstat(), directory=directory)

    @staticmethod
    def _check_info(path: Path, info: os.stat_result, *, directory: bool) -> None:
        """Check the same inode used for reading or directory traversal."""
        kind_ok = stat.S_ISDIR(info.st_mode) if directory else stat.S_ISREG(info.st_mode)
        if not kind_ok:
            raise PublicRouteError(f"{path} is not a plain {'folder' if directory else 'file'}")
        if not hasattr(os, "geteuid"):
            if getattr(info, "st_file_attributes", 0) & stat.FILE_ATTRIBUTE_REPARSE_POINT:
                raise PublicRouteError(f"{path} is a reparse point")
            return
        if info.st_uid != os.geteuid():
            raise PublicRouteError(f"{path} belongs to another user")
        if info.st_mode & GROUP_OTHER:
            raise PublicRouteError(
                f"{path} is open to other users (mode {stat.S_IMODE(info.st_mode):o})"
            )

    def _check_open_file(self, path: Path, opened: os.stat_result) -> None:
        self._check_info(path, opened, directory=False)
        named = path.lstat()
        self._check_info(path, named, directory=False)
        if not os.path.samestat(opened, named):
            raise PublicRouteError("private file changed during open")

    def _write(self, path: Path, data: bytes, mode: int = FILE_MODE) -> None:
        """Writes `data` to a new file of the final mode beside `path`, then renames it over `path`."""
        if len(data) > MAX_FILE:
            raise PublicRouteError("certificate file exceeds its limit")
        self._private_dir(path.parent)
        temporary = path.with_name(f".{path.name}.{os.getpid()}.{secrets.token_hex(8)}.new")
        created = False
        try:
            descriptor = os.open(
                temporary, os.O_WRONLY | os.O_CREAT | os.O_EXCL | getattr(os, "O_NOFOLLOW", 0), mode
            )
            created = True
            with os.fdopen(descriptor, "wb") as handle:
                handle.write(data)
                handle.flush()
                os.fsync(handle.fileno())
            temporary.replace(path)
        finally:
            if created:
                temporary.unlink(missing_ok=True)

    def _read(self, path: Path) -> bytes | None:
        """The file's bytes, None when absent; raises on a wider mode, another owner or a symlink."""
        try:
            self._check(path, directory=False)
            flags = os.O_RDONLY | getattr(os, "O_NOFOLLOW", 0) | getattr(os, "O_NONBLOCK", 0)
            with os.fdopen(os.open(path, flags), "rb") as stream:
                self._check_open_file(path, os.fstat(stream.fileno()))
                data = stream.read(MAX_FILE + 1)
        except FileNotFoundError:
            return None
        if len(data) > MAX_FILE:
            raise PublicRouteError("certificate file exceeds its limit")
        return data

    def prepare(self, name: str, *, staging: bool) -> None:
        """Makes (or checks) every folder a certificate needs, before the authority is asked."""
        self._private_dir(self.folder(name, staging=staging))
        self._private_dir(self.challenge_folder())

    # -- account key ------------------------------------------------------------------------------

    def account_key(self, *, staging: bool) -> bytes | None:
        """The account key's PEM, None before the first registration."""
        return self._read(self.root / ("staging" if staging else "production") / ACCOUNT)

    def save_account_key(self, pem: bytes, *, staging: bool) -> None:
        """Keeps the account key (0600)."""
        self._write(self.root / ("staging" if staging else "production") / ACCOUNT, pem)

    # -- certificate ------------------------------------------------------------------------------

    def serving(self, name: str, *, staging: bool) -> bytes | None:
        """The key and chain currently kept for `name`, None when none."""
        return self._read(self.folder(name, staging=staging) / SERVING)

    def install(self, name: str, key_pem: bytes, chain_pem: bytes, *, staging: bool) -> None:
        """Replaces the served pair for `name` in one rename."""
        if not key_pem.strip() or not chain_pem.strip():
            raise PublicRouteError("an empty key or certificate is never installed")
        self._write(
            self.folder(name, staging=staging) / SERVING, key_pem.rstrip() + b"\n" + chain_pem
        )

    def forget(self, name: str) -> None:
        """Deletes the certificate, key and state of `name` under both authorities, and its record."""
        for staging in (False, True):
            folder = self.folder(name, staging=staging)
            if folder.is_symlink():
                folder.unlink()
            elif folder.is_dir():
                shutil.rmtree(folder)
        with self.names_lock():
            names = self.names()
            if name in names.values():
                kept = {kind: None if held == name else held for kind, held in names.items()}
                self.save_names(kept["project"], kept["own"])

    # -- state ------------------------------------------------------------------------------------

    def state(self, name: str, *, staging: bool) -> dict[str, Any] | None:
        """The state record, None when absent or unreadable (the caller then treats it as unknown)."""
        raw = self._read(self.folder(name, staging=staging) / STATE)
        if raw is None:
            return None
        try:
            value = json.loads(raw)
        except ValueError:
            return None
        return value if isinstance(value, dict) else None

    def save_state(self, name: str, record: dict[str, Any], *, staging: bool) -> None:
        """Writes the state record; only the known fields are kept."""
        kept = {field: record.get(field) for field in STATE_FIELDS}
        kept["name"] = name
        self._write(
            self.folder(name, staging=staging) / STATE,
            (json.dumps(kept, indent=2, sort_keys=True) + "\n").encode(),
        )

    # -- served names -----------------------------------------------------------------------------

    def names(self) -> dict[str, str | None]:
        """The served names `{"project": ..., "own": ...}`; both None when none is recorded.

        An unreadable or odd record reads as no names: nothing is then served for them.
        """
        empty: dict[str, str | None] = {"project": None, "own": None}
        raw = self._read(self.root / NAMES)
        if raw is None:
            return empty
        try:
            value = json.loads(raw)
        except ValueError:
            return empty
        if not isinstance(value, dict):
            return empty
        return {
            kind: value[kind]
            if isinstance(value.get(kind), str) and valid_name(value[kind])
            else None
            for kind in empty
        }

    def save_names(self, project: str | None, own: str | None) -> None:
        """Records which names are served; refuses an invalid name."""
        for name in (project, own):
            if name is not None and not valid_name(name):
                raise PublicRouteError(f"not a usable public name: {name!r}")
        self._write(
            self.root / NAMES,
            (
                json.dumps({"project": project, "own": own}, indent=2, sort_keys=True) + "\n"
            ).encode(),
        )

    @staticmethod
    def internet_key(name: str) -> str:
        """The key the node's sign-in matches an account under (`public_limits::name_key`)."""
        return name.strip().lower()[:NAME_KEY_CHARS]

    def denied(self) -> list[str]:
        """The accounts barred from the internet (PW-6), as keys; none when no list is kept.

        Raises:
            PublicRouteError: When a list is kept but cannot be read: the sign-in then bars everyone.
        """
        raw = self._read(self.root / DENIED)
        if raw is None:
            return []
        try:
            value = json.loads(raw)
        except ValueError as error:
            raise PublicRouteError("the internet bar list cannot be read") from error
        names = value.get("denied") if isinstance(value, dict) else None
        if not isinstance(names, list) or not all(isinstance(n, str) for n in names):
            raise PublicRouteError("the internet bar list cannot be read")
        return [self.internet_key(n) for n in names]

    def request_unlock(self, name: str) -> str:
        """Asks the running sign-in to lift the lockout of `name` (PW-53, PW-43).

        The lockout lives in the web server's memory; it takes the request at the account's next
        sign-in, before the password is looked at.

        Returns:
            str: The account key the request is for.
        """
        key = self.internet_key(name)
        self._write(self.root / UNLOCKS / hashlib.sha256(key.encode()).hexdigest(), b"")
        return key

    def set_denied(self, name: str, barred: bool) -> bool:
        """Bars `name` from the internet or lifts the bar; True when the list changed."""
        key = self.internet_key(name)
        if not key:
            raise PublicRouteError("an account name is required")
        with self._lock(self.root / DENIED_LOCK):
            names = self.denied()
            if (key in names) == barred:
                return False
            names = sorted({*names, key}) if barred else [n for n in names if n != key]
            self._write(
                self.root / DENIED,
                (json.dumps({"denied": names}, indent=2) + "\n").encode(),
            )
            return True

    @contextmanager
    def names_lock(self) -> Iterator[None]:
        """Holds the names record's lock (across processes) for one read-modify-write of it."""
        with self._lock(self.root / NAMES_LOCK):
            yield

    @contextmanager
    def state_lock(self) -> Iterator[None]:
        """Holds the state records' lock (across processes) for one read-modify-write of one."""
        with self._lock(self.root / STATE_LOCK):
            yield

    @contextmanager
    def _lock(self, path: Path, *, wait: bool = True, create: bool = True) -> Iterator[None]:
        self._private_dir(path.parent)
        flags = os.O_RDWR | getattr(os, "O_NOFOLLOW", 0) | getattr(os, "O_NONBLOCK", 0)
        if create:
            flags |= os.O_CREAT
        with os.fdopen(os.open(path, flags, FILE_MODE), "r+b") as handle:
            self._check_open_file(path, os.fstat(handle.fileno()))
            try:
                FileLock.lock(handle, wait=wait)
            except BlockingIOError as error:
                raise PublicRouteError(
                    "a public certificate operation is already in progress"
                ) from error
            try:
                yield
            finally:
                FileLock.unlock(handle)

    @contextmanager
    def issuing(self, name: str) -> Iterator[None]:
        """Keep the live marker locked until issuance finishes. A crashed holder loses the lock."""
        with self._lock(self.root / "issuance.lock", wait=False):
            self.mark_pending(name)
            try:
                with self._lock(self.pending_folder() / name, create=False):
                    yield
            finally:
                self.unmark_pending(name)

    # -- hosts being issued their first certificate -----------------------------------------------

    def pending_folder(self) -> Path:
        """Where a marker per host being issued its first certificate sits; port 80 reads it."""
        return self.root / PENDING

    def mark_pending(self, name: str) -> None:
        """Lets port 80 answer the challenge (only) for `name` while its certificate is asked for."""
        if not valid_name(name):
            raise PublicRouteError(f"not a usable public name: {name!r}")
        self._write(self.pending_folder() / name, b"")

    def unmark_pending(self, name: str) -> None:
        """Ends `mark_pending`; safe to call when nothing is marked."""
        if valid_name(name):
            (self.pending_folder() / name).unlink(missing_ok=True)

    # -- challenges -------------------------------------------------------------------------------

    @staticmethod
    def _token(token: str) -> str:
        """`token` when it is a bare base64url word; the file name is never built from anything else."""
        if not TOKEN.fullmatch(token):
            raise PublicRouteError(
                "an ACME token is 1 to 128 characters of letters, digits, - and _"
            )
        return token

    def put_challenge(self, token: str, authorisation: str) -> Path:
        """Writes the answer for `token` where the port-80 responder serves it."""
        path = self.challenge_folder() / self._token(token)
        self._write(path, authorisation.encode())
        return path

    def drop_challenge(self, token: str) -> None:
        """Removes the answer for `token` (the challenge is over)."""
        (self.challenge_folder() / self._token(token)).unlink(missing_ok=True)
