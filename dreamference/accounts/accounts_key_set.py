"""The primary's signing-key set: current, at most one next and one retiring key (ENTERPRISE_AUTH §6.2).

The files sit beside the account store, each mode 0600: `signing-key.pem` is the current key (the
single key of every earlier release, unchanged), `signing-key-next.pem` the key listed but not yet
signing, `signing-key-retiring.pem` the key that signed until the last rollover. `signing-keys.json`
holds only times and key ids, never a key. A rollover:

1. stages the next key (listed in the JWKS at once; it signs nothing for `NEXT_LEAD_S`, an hour);
2. promotes it (it becomes `signing-key.pem`, the old key becomes the retiring one);
3. deletes the retiring key's private part `RETIRE_AFTER_S` later (the access-token lifetime plus
   five minutes).

Several processes share the files (the service, `ragon-admin`): every change happens under an
exclusive `flock`, and a reader re-reads when the state file changed. Time-driven steps run lazily in
`sync()`. Nothing here logs a key.
"""

import base64
import contextlib
import hashlib
import json
import os
import secrets
import time
from collections.abc import Callable, Iterator
from pathlib import Path
from typing import Any, Final

try:  # a Windows interpreter has no fcntl (and no primary: the lock is then not needed)
    import fcntl
except ModuleNotFoundError:  # pragma: no cover
    fcntl = None  # type: ignore[assignment]

from cryptography.hazmat.primitives import serialization
from cryptography.hazmat.primitives.asymmetric import rsa

from dreamference.accounts.accounts_key_set_error import KeySetError as KeySetError
from dreamference.accounts.accounts_signing_key import SigningKey

KEY_MODE: Final[int] = 0o600
KEY_BITS: Final[int] = 2048
ACCESS_LIFETIME_S: Final[int] = 3600
# The next key is listed this long before it signs: a secondary re-reads the JWKS hourly.
NEXT_LEAD_S: Final[int] = 3600
MIN_RELEASE_PARTS: Final[int] = 3
# The retiring key stays listed for the access-token lifetime plus five minutes.
RETIRE_AFTER_S: Final[int] = ACCESS_LIFETIME_S + 300
DEFAULT_AUTO_DAYS: Final[int] = 90
MIN_AUTO_DAYS: Final[int] = 30
MAX_AUTO_DAYS: Final[int] = 365
DAY_S: Final[int] = 86400
# A refused automatic rollover is tried again after this long (the fleet may have been upgraded).
REFUSED_RETRY_S: Final[int] = 3600
CURRENT_SINCE: Final[str] = "current_since"
ENVELOPE_FILE: Final[str] = "admin-envelope-key.pem"
STATE_FILE: Final[str] = "signing-keys.json"
NEXT_FILE: Final[str] = "signing-key-next.pem"
RETIRING_FILE: Final[str] = "signing-key-retiring.pem"
LOCK_FILE: Final[str] = "signing-keys.lock"
# The first release whose members re-read the primary's key set.
MIN_MEMBER_RELEASE: Final[tuple[int, int, int]] = (0, 9, 11)

# () -> [(member name, its release as advertised, or None when it is not known)]
Members = Callable[[], list[tuple[str, str | None]]]


class AccountsKeySet:
    """The key files and their timetable; the signer asks it for the keys that count now."""

    def __init__(
        self,
        current_path: Path,
        clock: Callable[[], float] = time.time,
        journal: Callable[[str], object] | None = None,
        members: Members | None = None,
        rolling: bool = True,
    ) -> None:
        """Loads the set, adopting an existing single key as the current one.

        Args:
            current_path: The current key's PEM (`signing-key.pem`); the others sit beside it.
            clock: Seconds since the epoch; tests drive it.
            journal: Receives one line per step; never a key. Silent when None.
            members: The paired members and their releases, for the old-member refusal.
            rolling: False for a key that never rolls over (the Admin envelope key).
        """
        self.rolling = rolling
        self.dir = current_path.parent
        self.current_path = current_path
        self.clock = clock
        self.journal = journal or (lambda _line: None)
        self.members = members
        self.retry_at = 0.0
        self.seen: tuple[int, int] | None = None
        self.state: dict[str, Any] = {}
        self.keys: dict[str, SigningKey] = {}
        self.current_kid = ""
        # No sync here: the first read happens after the caller wired the journal and the members
        # (an upgraded key older than the interval must meet the old-member refusal and the audit).
        self.adopt()

    # ----- files ------------------------------------------------------------------------------

    @property
    def state_path(self) -> Path:
        """The timetable."""
        return self.dir / STATE_FILE

    @contextlib.contextmanager
    def locked(self) -> Iterator[None]:
        """An exclusive lock across processes for every change of the files."""
        self.dir.mkdir(parents=True, exist_ok=True)
        fd = os.open(self.dir / LOCK_FILE, os.O_CREAT | os.O_RDWR, KEY_MODE)
        try:
            if fcntl is not None:
                fcntl.flock(fd, fcntl.LOCK_EX)
            yield
        finally:
            os.close(fd)

    @staticmethod
    def kid_of(public: rsa.RSAPublicKey) -> str:
        """The key id: the first 12 bytes of the SHA-256 of its DER, base64url (as every release)."""
        der = public.public_bytes(
            serialization.Encoding.DER, serialization.PublicFormat.SubjectPublicKeyInfo
        )
        digest = hashlib.sha256(der).digest()[:12]
        return base64.urlsafe_b64encode(digest).decode("ascii").rstrip("=")

    @classmethod
    def read_key(cls, path: Path) -> SigningKey:
        """Reads one PEM (mode forced to 0600)."""
        path.chmod(KEY_MODE)
        loaded = serialization.load_pem_private_key(path.read_bytes(), password=None)
        if not isinstance(loaded, rsa.RSAPrivateKey):
            raise ValueError(f"{path} is not an RSA key.")
        public = loaded.public_key()
        return SigningKey(cls.kid_of(public), loaded, public)

    @classmethod
    def write_key(cls, path: Path) -> SigningKey:
        """Generates a key and writes it with mode 0600 from its first byte (never over a file)."""
        key = rsa.generate_private_key(public_exponent=65537, key_size=KEY_BITS)
        pem = key.private_bytes(
            serialization.Encoding.PEM,
            serialization.PrivateFormat.PKCS8,
            serialization.NoEncryption(),
        )
        path.parent.mkdir(parents=True, exist_ok=True)
        cls.publish(path, pem)
        public = key.public_key()
        return SigningKey(cls.kid_of(public), key, public)

    @staticmethod
    def publish(path: Path, pem: bytes) -> None:
        """Puts a whole key at `path`; a write that fails leaves nothing there.

        Raises:
            FileExistsError: Another process was first; its key stays.
        """
        made = path.with_name(f"{path.name}.{os.getpid()}.{secrets.token_hex(4)}.new")
        fd = os.open(made, os.O_CREAT | os.O_EXCL | os.O_WRONLY, KEY_MODE)
        try:
            with os.fdopen(fd, "wb") as handle:
                handle.write(pem)
            os.link(made, path)  # a link never replaces
        finally:
            made.unlink()

    @classmethod
    def ensure_envelope(cls, current_path: Path) -> Path:
        """The Admin envelope key beside `current_path`: made as a copy of the current key.

        Members pin the envelope's public key, so a rollover must find the copy already made:
        `stage` and `rotate_and_retire_now` call this before they change the current key.
        A copy another process made first stands; with no current key there is nothing to copy.
        """
        target = current_path.parent / ENVELOPE_FILE
        if target.exists() or not current_path.exists():
            return target
        with contextlib.suppress(FileExistsError):
            cls.publish(target, current_path.read_bytes())
        return target

    def adopt(self) -> None:
        """Creates the first key, or takes the existing single one as current (an upgrade).

        Nothing else is written until a rollover step is: an upgraded node's files are the one PEM.
        """
        if not self.current_path.exists():
            with contextlib.suppress(FileExistsError):  # another process made it first
                self.write_key(self.current_path)
        self.read_key(self.current_path)  # refuses a key that is not RSA, forces mode 0600

    def since(self) -> float:
        """When the current key began: the timetable's word, else its file's age (an upgrade)."""
        if CURRENT_SINCE in self.state:
            return float(self.state[CURRENT_SINCE])
        return self.current_path.stat().st_mtime

    def save(self, state: dict[str, Any]) -> None:
        """Writes the timetable atomically (mode 0600). Locked."""
        state.setdefault(CURRENT_SINCE, self.since())
        temp = self.state_path.with_name(STATE_FILE + ".tmp")
        fd = os.open(temp, os.O_CREAT | os.O_TRUNC | os.O_WRONLY, KEY_MODE)
        with os.fdopen(fd, "w") as handle:
            json.dump(state, handle, indent=2, sort_keys=True)
        Path(temp).replace(self.state_path)

    def stamp(self) -> tuple[int, int]:
        """What changed on disk, as the state file's size and mtime."""
        try:
            info = self.state_path.stat()
        except FileNotFoundError:
            return 0, 0
        return info.st_mtime_ns, info.st_size

    # ----- reading ----------------------------------------------------------------------------

    def load(self) -> None:
        """Re-reads the files and reconciles a rollover that a crash cut in two."""
        try:
            state = json.loads(self.state_path.read_text())
        except FileNotFoundError:
            state = {"version": 1, "next": None, "retiring": None, "auto_days": DEFAULT_AUTO_DAYS}
        current = self.read_key(self.current_path)
        keys = {current.kid: current}
        nxt, retiring = state.get("next"), state.get("retiring")
        if nxt and nxt.get("kid") == current.kid:  # promoted, the state not yet written
            # No copy, or one that cannot be read, stops no start.
            with contextlib.suppress(FileNotFoundError, ValueError):
                old = self.read_key(self.dir / RETIRING_FILE)
                retiring = self.retiring_entry(old.kid, float(nxt["sign_at"]))
                state.update({CURRENT_SINCE: float(nxt["sign_at"]), "retiring": retiring})
            nxt = state["next"] = None
        if nxt:
            path = self.dir / NEXT_FILE
            if path.exists():
                staged = self.read_key(path)
                if staged.kid == nxt["kid"]:
                    keys[staged.kid] = staged
                else:
                    nxt = state["next"] = None
            else:
                nxt = state["next"] = None
        if retiring and (self.dir / RETIRING_FILE).exists():
            old = self.read_key(self.dir / RETIRING_FILE)
            if old.kid == retiring["kid"] and old.kid != current.kid:
                keys[old.kid] = old
            else:
                state["retiring"] = None
        elif retiring:
            state["retiring"] = None
        self.state, self.keys, self.current_kid = state, keys, current.kid
        self.seen = self.stamp()

    def sync(self) -> None:
        """Re-reads after another process's change and runs the steps whose time has come."""
        if self.seen != self.stamp():
            self.load()
        due = self.due()
        if due:
            with self.locked():
                self.load()
                self.advance()

    def due(self) -> bool:
        """Whether a timed step may be due (cheap, no lock)."""
        if not self.rolling:  # the envelope key shares the timetable file but never moves with it
            return False
        now = self.clock()
        nxt, retiring = self.state.get("next"), self.state.get("retiring")
        if nxt and now >= nxt["sign_at"]:
            return True
        if retiring and now >= retiring["delete_at"]:
            return True
        return self.auto_due(now) and now >= self.retry_at

    def auto_due(self, now: float) -> bool:
        """Whether the automatic rollover should start."""
        days = int(self.state.get("auto_days") or 0)
        if not self.rolling or days <= 0 or self.state.get("next"):
            return False
        return now - self.since() >= days * DAY_S

    # ----- the timetable ----------------------------------------------------------------------

    def advance(self) -> None:
        """Runs the timed steps: promote, delete the retiring key, start the automatic rollover.

        Locked, after `load()`.
        """
        now = self.clock()
        nxt, retiring = self.state.get("next"), self.state.get("retiring")
        if retiring and now >= retiring["delete_at"]:
            self.delete_retiring("expired")
        if nxt and now >= nxt["sign_at"]:
            # The swap counts from its scheduled moment, not from a late first call: nothing signed
            # with the old key after it, so the retiring key's hour starts there.
            self.promote(float(nxt["sign_at"]))
            retiring = self.state.get("retiring")
            if retiring and now >= retiring["delete_at"]:
                self.delete_retiring("expired")
        elif self.auto_due(now):
            try:
                self.stage(now, automatic=True)
            except KeySetError as error:
                self.retry_at = now + REFUSED_RETRY_S
                self.journal(f"signing_key event=auto_rollover_refused reason={self.words(error)}")

    @staticmethod
    def words(error: object) -> str:
        """One journal-safe token for a reason."""
        return "_".join(str(error).split())[:120]

    def delete_retiring(self, why: str) -> None:
        """Removes the retiring key's private part and its listing. Locked."""
        entry = self.state.get("retiring")
        with contextlib.suppress(FileNotFoundError):
            (self.dir / RETIRING_FILE).unlink()
        self.state["retiring"] = None
        self.save(self.state)
        if entry:
            self.keys.pop(entry["kid"], None)
            self.journal(f"signing_key event=retired kid={entry['kid']} reason={why}")

    @staticmethod
    def retiring_entry(kid: str, swapped_at: float) -> dict[str, Any]:
        """The timetable's entry of the key that signed until `swapped_at`."""
        return {"kid": kid, "delete_at": swapped_at + RETIRE_AFTER_S}

    def promote(self, now: float) -> None:
        """The next key becomes current; the current key becomes the retiring one. Locked."""
        entry = self.state["next"]
        old_kid = self.current_kid
        if self.state.get("retiring"):
            self.delete_retiring("replaced")
        # Order matters for a crash: the retiring copy first, then the swap, then the state.
        retiring_path = self.dir / RETIRING_FILE
        fd = os.open(retiring_path, os.O_CREAT | os.O_TRUNC | os.O_WRONLY, KEY_MODE)
        with os.fdopen(fd, "wb") as handle:
            handle.write(self.current_path.read_bytes())
        Path(self.dir / NEXT_FILE).replace(self.current_path)
        # `self.state` keeps the due step until the timetable is written: a failure is reconciled.
        retiring = self.retiring_entry(old_kid, now)
        self.save({**self.state, CURRENT_SINCE: now, "next": None, "retiring": retiring})
        self.load()
        self.journal(f"signing_key event=promoted kid={entry['kid']} retiring={old_kid}")

    def check_fleet(self, acknowledge: bool) -> None:
        """Refuses while a member that cannot re-read the key set is in the fleet.

        A member counts as able when it advertises release 0.9.11 or later. One that is paired
        but not seen on the network, or advertises something unreadable, is unknown and counts as
        unable: an acknowledgement (manual rotation only) overrides it.
        """
        if self.members is None or acknowledge:
            return
        old = [
            f"{name} ({release or 'release unknown'})"
            for name, release in self.members()
            if not self.can_reread(release)
        ]
        if old:
            raise KeySetError(
                "a paired member cannot re-read the key set: " + ", ".join(sorted(old))
            )

    @classmethod
    def can_reread(cls, release: str | None) -> bool:
        """Whether an advertised release (`0.9.11`, `0.9.11-rc.2`, `1.0.0`) re-reads the JWKS."""
        if not release:
            return False
        base = release.split("-", 1)[0].split("+", 1)[0]
        pieces = base.split(".")
        # `int()` also reads "+9", "9_0", " 9" and non-ASCII digits: only plain ASCII digits count.
        if not all(piece.isascii() and piece.isdigit() for piece in pieces):
            return False
        try:
            parts = tuple(int(piece) for piece in pieces)
        except ValueError:  # a piece of thousands of digits is over int()'s limit
            return False
        return len(parts) >= MIN_RELEASE_PARTS and parts[:MIN_RELEASE_PARTS] >= MIN_MEMBER_RELEASE

    def stage(self, now: float, automatic: bool = False, acknowledge: bool = False) -> SigningKey:
        """Creates the next key and lists it; it signs `NEXT_LEAD_S` later. Locked, after `load()`."""
        if not self.rolling:
            raise KeySetError("this key does not roll over")
        if self.state.get("next"):
            raise KeySetError("a rollover is already under way")
        self.check_fleet(acknowledge)
        self.ensure_envelope(self.current_path)
        with contextlib.suppress(FileNotFoundError):
            (self.dir / NEXT_FILE).unlink()  # a leftover of a crashed attempt
        staged = self.write_key(self.dir / NEXT_FILE)
        signs_at = now + NEXT_LEAD_S
        retiring = self.state.get("retiring")
        if retiring:  # never two keys leave at once: the old one is gone before this one signs
            signs_at = max(signs_at, float(retiring["delete_at"]))
        self.state["next"] = {"kid": staged.kid, "listed_at": now, "sign_at": signs_at}
        self.save(self.state)
        self.keys[staged.kid] = staged
        how = "auto" if automatic else "manual"
        self.journal(
            f"signing_key event=staged kid={staged.kid} how={how} signs_at={int(signs_at)}"
        )
        return staged

    # ----- the commands (`ragon-admin node signing-key ...`, the Admin API's wrappers) ---------

    def rotate_now(self, acknowledge: bool = False) -> dict[str, Any]:
        """Starts a rollover now: the next key is listed at once and signs an hour later.

        Args:
            acknowledge: Go on although a member that cannot re-read the key set is paired.

        Raises:
            KeySetError: A rollover is under way, or a member cannot re-read the key set.
        """
        if not self.rolling:
            raise KeySetError("this key does not roll over")
        with self.locked():
            self.load()
            self.stage(self.clock(), acknowledge=acknowledge)
            if acknowledge:
                self.journal("signing_key event=acknowledged_old_members")
        return self.status()

    def rotate_and_retire_now(self, acknowledge: bool = False) -> dict[str, Any]:
        """For a suspected compromise: a new key signs at once, every older key leaves the JWKS.

        Outstanding access tokens stop verifying; clients replace them with their refresh tokens.
        A staged next key is discarded too (it was made on this node).

        Raises:
            KeySetError: A member that cannot re-read the key set is paired and no acknowledgement.
        """
        if not self.rolling:
            raise KeySetError("this key does not roll over")
        with self.locked():
            self.load()
            self.check_fleet(acknowledge)
            self.ensure_envelope(self.current_path)
            now = self.clock()
            old = self.current_kid
            with contextlib.suppress(FileNotFoundError):
                (self.dir / "signing-key-new.pem").unlink()  # an interrupted attempt's leftover
            fresh = self.write_key(self.dir / "signing-key-new.pem")
            for name in (NEXT_FILE, RETIRING_FILE):
                with contextlib.suppress(FileNotFoundError):
                    (self.dir / name).unlink()
            Path(self.dir / "signing-key-new.pem").replace(self.current_path)
            self.state.update({CURRENT_SINCE: now, "next": None, "retiring": None})
            self.save(self.state)
            self.load()
            self.journal(f"signing_key event=rotated_and_retired kid={fresh.kid} removed={old}")
        return self.status()

    def set_auto(self, days: int | None, reason: str = "") -> dict[str, Any]:
        """The automatic interval, 30 to 365 days, or off (None) with an audited reason.

        Raises:
            KeySetError: A value outside the range, or off without a reason.
        """
        if days is None:
            if not reason.strip():
                raise KeySetError("switching the automatic rollover off needs a reason")
        elif not MIN_AUTO_DAYS <= days <= MAX_AUTO_DAYS:
            raise KeySetError(f"the interval is {MIN_AUTO_DAYS} to {MAX_AUTO_DAYS} days")
        with self.locked():
            self.load()
            self.state["auto_days"] = days or 0
            self.state["auto_off_reason"] = "" if days else reason.strip()
            self.save(self.state)
            shown = f"days={days}" if days else f"off reason={self.words(reason.strip())}"
            self.journal(f"signing_key event=auto_set {shown}")
        return self.status()

    def status(self) -> dict[str, Any]:
        """What Admin shows: the key ids and times, never a key."""
        self.sync()
        nxt, retiring = self.state.get("next"), self.state.get("retiring")
        days = int(self.state.get("auto_days") or 0)
        return {
            "current": {"kid": self.current_kid, "since": self.since()},
            "next": {"kid": nxt["kid"], "signs_at": nxt["sign_at"]} if nxt else None,
            "retiring": (
                {"kid": retiring["kid"], "deleted_at": retiring["delete_at"]} if retiring else None
            ),
            "auto_days": days or None,
            "auto_off_reason": self.state.get("auto_off_reason", ""),
            "next_auto_at": (self.since() + days * DAY_S if days and not nxt else None),
        }

    # ----- what the signer uses ---------------------------------------------------------------

    def signing(self) -> SigningKey:
        """The key that signs now."""
        self.sync()
        return self.keys[self.current_kid]

    def listed(self) -> list[SigningKey]:
        """The keys of the JWKS: current, then next, then retiring."""
        self.sync()
        order = [self.current_kid]
        order += [
            entry["kid"] for entry in (self.state.get("next"), self.state.get("retiring")) if entry
        ]
        return [self.keys[kid] for kid in order if kid in self.keys]
