"""Node join by one-time code (specs/DREAMFERENCE_RAGON_ADMIN_UI.md, row A11, RQ-15.1).

The primary mints a code (`JoinCode.mint`); the new box types or scans it (`JoinCode.payload` is
what the QR carries) and runs `JoinCode.join`, which redeems the code on the primary, pairs, pins
the primary, syncs the model and checks the result. The code is a secret (it lets a box in), so:

- only a salted hash of the code is stored on the primary, never the code itself;
- a code works once: redeeming deletes it before anything else happens, whatever follows;
- a code expires (at most one hour);
- a wrong code is refused, never says whether a code exists, and after `MAX_FAILURES` wrong tries
  every open code is withdrawn (mint again on the primary);
- the comparison is constant time;
- load, change and save of the store run under one exclusive file lock, so a code is redeemed by
  exactly one caller even across processes and threads; an unreadable or malformed store refuses;
- a redeem names the new box's node id and public key; the primary records a one-time pairing
  grant for that key only, and returns its own node id, name, public key and host key fingerprint,
  which the new box checks against the id the QR carried.

Everything the steps need from the world (the primary, the pairing, the settings, the model
sync, the check) arrives through `Any`, so tests need no ssh, mDNS or network.
"""

import contextlib
import hashlib
import hmac
import json
import os
import secrets
import socket
import tempfile
import threading
import time
from collections.abc import Callable, Iterator
from contextlib import contextmanager
from pathlib import Path
from typing import Any, Final, TypeVar

from dreamference.node.join_transport import JoinTransport
from dreamference.node.node_identity import NodeIdentity
from dreamference.node.node_pairing import NODE_ID

WINDOWS_OS: Final[str] = "nt"
LOCK_RETRY_S: Final[float] = 0.005
_WINDOWS_LOCK: Final[threading.Lock] = threading.Lock()

T = TypeVar("T")
MAX_TTL_S: Final[int] = 3600
DEFAULT_TTL_S: Final[int] = 600
MAX_FAILURES: Final[int] = 5
CODE_GROUPS: Final[int] = 4
GROUP_LEN: Final[int] = 4
ALPHABET: Final[str] = "ABCDEFGHJKMNPQRSTUVWXYZ23456789"  # no 0/O/1/I/L
PAYLOAD_PREFIX: Final[str] = "ragon-join:"
SEPARATOR: Final[str] = "#"
PAIRING_TTL_S: Final[int] = 600

# User-facing text, one table (keys ready for the translation table).
TEXT: Final[dict[str, str]] = {
    "join.refused": "That code was not accepted. Mint a new one on the primary.",
    "join.locked": "Too many wrong codes. Mint a new code on the primary.",
    "join.ttl": "A join code lasts at most one hour.",
    "join.step.redeem": "Checking the code",
    "join.step.pair": "Pairing with the primary",
    "join.step.primary": "Setting the primary",
    "join.step.model": "Copying the model",
    "join.step.check": "Checking the node",
    "join.failed": "Joining stopped at: {step}. {detail}",
    "join.failed_step": "Joining stopped at: {step}.",
    "join.wrong_primary": "The primary is not the one the code came from. Nothing was set.",
    "join.done": "This node has joined {primary}.",
}


class JoinCode:
    """The code store on the primary and the join sequence on the new box."""

    @classmethod
    def path(cls) -> Path:
        """Where the open codes are kept (hashes only)."""
        base = Path(os.environ.get("XDG_CONFIG_HOME") or Path.home() / ".config")
        return base / "dreamference" / "join-codes.json"

    @staticmethod
    def _acquire_windows_lock(fd: int) -> None:
        import msvcrt

        while True:
            os.lseek(fd, 0, os.SEEK_SET)
            try:
                msvcrt.locking(fd, msvcrt.LK_NBLCK, 1)  # type: ignore[attr-defined]
            except OSError:
                time.sleep(LOCK_RETRY_S)
            else:
                return

    @staticmethod
    def _release_windows_lock(fd: int) -> None:
        import msvcrt

        os.lseek(fd, 0, os.SEEK_SET)
        with contextlib.suppress(OSError):
            msvcrt.locking(fd, msvcrt.LK_UNLCK, 1)  # type: ignore[attr-defined]

    @classmethod
    @contextmanager
    def _windows_locked(cls, fd: int) -> Iterator[None]:
        with _WINDOWS_LOCK:
            cls._acquire_windows_lock(fd)
            try:
                yield
            finally:
                cls._release_windows_lock(fd)

    @classmethod
    @contextmanager
    def _locked(cls) -> Iterator[None]:
        """Hold an exclusive lock on the store across load, change and save."""
        path = cls.path()
        path.parent.mkdir(parents=True, exist_ok=True)
        fd = os.open(path.with_name(path.name + ".lock"), os.O_RDWR | os.O_CREAT, 0o600)
        try:
            if os.name == WINDOWS_OS:
                with cls._windows_locked(fd):
                    yield
            else:
                import fcntl  # POSIX only; imported here so the module also loads on Windows

                fcntl.flock(fd, fcntl.LOCK_EX)
                yield
        finally:
            os.close(fd)

    @classmethod
    def _closed(cls) -> dict[str, Any]:
        return {"failures": MAX_FAILURES, "codes": [], "pairings": []}

    @classmethod
    def _load(cls) -> dict[str, Any]:
        """Read the store; a missing file is empty, any other trouble refuses everything."""
        try:
            data = json.loads(cls.path().read_text())
        except FileNotFoundError:
            return {"failures": 0, "codes": [], "pairings": []}
        except (OSError, ValueError):
            return cls._closed()
        if not isinstance(data, dict) or not isinstance(data.get("codes"), list):
            return cls._closed()
        failures = data.get("failures", 0)
        pairings = data.get("pairings", [])
        if (
            isinstance(failures, bool)
            or not isinstance(failures, int)
            or not isinstance(pairings, list)
            or not all(isinstance(e, dict) for e in data["codes"] + pairings)
        ):
            return cls._closed()
        data["failures"] = failures
        data["pairings"] = pairings
        return data

    @classmethod
    def _save(cls, data: dict[str, Any]) -> None:
        path = cls.path()
        path.parent.mkdir(parents=True, exist_ok=True)
        fd, name = tempfile.mkstemp(dir=path.parent, prefix=f".{path.name}.", suffix=".tmp")
        try:
            with os.fdopen(fd, "w") as handle:
                handle.write(json.dumps(data))
            Path(name).replace(path)
        except BaseException:
            Path(name).unlink(missing_ok=True)
            raise

    @classmethod
    def _digest(cls, salt: str, code: str) -> str:
        return hashlib.sha256(f"{salt}:{cls.normalise(code)}".encode()).hexdigest()

    @classmethod
    def normalise(cls, code: str) -> str:
        """Upper-case the code and drop separators and spaces, as typed on a phone."""
        return "".join(ch for ch in code.upper() if ch.isalnum())

    @classmethod
    def mint(
        cls,
        ttl_s: int = DEFAULT_TTL_S,
        model: str | None = None,
        now: Callable[[], float] = time.time,
    ) -> dict[str, Any]:
        """Mint a one-time code on the primary.

        Args:
            ttl_s: Lifetime in seconds, 1 to `MAX_TTL_S`.
            model: The model key the new node should receive, or None for the default.
            now: Clock, for tests.

        Returns:
            `code` (shown once), `expires` (epoch seconds) and `model`.

        Raises:
            ValueError (step, message): The lifetime is out of range.
        """
        if not 0 < ttl_s <= MAX_TTL_S:
            raise cls._error("mint", TEXT["join.ttl"])
        raw = "".join(secrets.choice(ALPHABET) for _ in range(CODE_GROUPS * GROUP_LEN))
        salt = secrets.token_hex(8)
        current = now()
        with cls._locked():
            data = cls._load()
            data["failures"] = 0
            data["codes"] = [c for c in data["codes"] if c.get("expires", 0) > current]
            data["pairings"] = [p for p in data["pairings"] if p.get("expires", 0) > current]
            data["codes"].append(
                {
                    "salt": salt,
                    "hash": cls._digest(salt, raw),
                    "expires": current + ttl_s,
                    "model": model,
                }
            )
            cls._save(data)
        shown = "-".join(raw[i : i + GROUP_LEN] for i in range(0, len(raw), GROUP_LEN))
        return {"code": shown, "expires": current + ttl_s, "model": model}

    @classmethod
    def payload(cls, code: str, address: str, node_id: str = "") -> str:
        """The text a QR carries: the primary's address, the code and the primary's node id."""
        text = f"{PAYLOAD_PREFIX}{address}{SEPARATOR}{code}"
        return f"{text}{SEPARATOR}{node_id}" if node_id else text

    @classmethod
    def parse_payload(cls, text: str) -> tuple[str, str, str] | None:
        """Split a scanned payload into (address, code, node id or ""), or None."""
        if not text.startswith(PAYLOAD_PREFIX) or SEPARATOR not in text:
            return None
        address, _, rest = text[len(PAYLOAD_PREFIX) :].partition(SEPARATOR)
        code, _, node_id = rest.partition(SEPARATOR)
        return (address, code, node_id) if address and code else None

    @classmethod
    def primary_identity(cls) -> dict[str, Any]:
        """The primary's own node id and name (the key and host key come from the pairing)."""
        return {"node_id": NodeIdentity.ensure(), "name": socket.gethostname()}

    @classmethod
    def redeem(
        cls,
        code: str,
        box_node_id: str,
        box_public_key: str,
        identity: dict[str, Any] | None = None,
        now: Callable[[], float] = time.time,
    ) -> dict[str, Any] | None:
        """Redeem a code on the primary: the grant on success, None on any refusal.

        Runs under the store lock, so exactly one caller gets a code. A matching, unexpired code
        is removed before this returns, so a second use fails. The new box must name its node id
        and public key; the primary records a one-time pairing grant for that key only
        (`pairing_granted`). After `MAX_FAILURES` wrong tries every open code is withdrawn. The
        refusal is the same for a wrong, expired and used code.

        Args:
            code: What was typed or scanned.
            box_node_id: The new box's node id.
            box_public_key: The new box's pairing public key.
            identity: The primary's node id, name, public key and host key fingerprint; the
                node id and name when None.
            now: Clock, for tests.

        Returns:
            The grant: `model` plus the primary's `identity`; None when refused.
        """
        with cls._locked():
            data = cls._load()
            current = now()
            if data["failures"] >= MAX_FAILURES:
                return None
            match: dict[str, Any] | None = None
            for entry in data["codes"]:
                same = hmac.compare_digest(
                    str(entry.get("hash", "")), cls._digest(str(entry.get("salt", "")), code)
                )
                if same and entry.get("expires", 0) > current:
                    match = entry
            if (
                match is None
                or not NODE_ID.fullmatch(box_node_id.strip())
                or not box_public_key.strip()
            ):
                data["failures"] += 1
                if data["failures"] >= MAX_FAILURES:
                    data["codes"] = []
                    data["pairings"] = []
                cls._save(data)
                return None
            data["codes"] = [c for c in data["codes"] if c is not match]
            data["failures"] = 0
            data["pairings"].append(
                {
                    "node_id": box_node_id.strip(),
                    "public_key": box_public_key.strip(),
                    "expires": current + PAIRING_TTL_S,
                }
            )
            cls._save(data)
        return {**(identity or cls.primary_identity()), "model": match.get("model")}

    @classmethod
    def pairing_granted(
        cls, box_node_id: str, box_public_key: str, now: Callable[[], float] = time.time
    ) -> bool:
        """Whether the primary held an unexpired pairing grant for this key; a match is consumed."""
        with cls._locked():
            data = cls._load()
            current = now()
            node_id, key = box_node_id.strip(), box_public_key.strip()
            match = next(
                (
                    p
                    for p in data["pairings"]
                    if p.get("node_id") == node_id
                    and hmac.compare_digest(str(p.get("public_key", "")), key)
                    and p.get("expires", 0) > current
                ),
                None,
            )
            if match is None:
                return False
            data["pairings"] = [p for p in data["pairings"] if p is not match]
            cls._save(data)
            return True

    @classmethod
    def join(
        cls,
        code: str,
        transport: JoinTransport,
        progress: Callable[[str], None] | None = None,
        expected_node_id: str = "",
    ) -> str:
        """Run the join on the new box.

        Args:
            code: The typed or scanned code.
            transport: The calls to the primary and this box.
            progress: Called with each step's label.
            expected_node_id: The primary's node id from the QR; a grant naming another id is
                refused at the `primary` step.

        Returns:
            The user-facing success line.

        Raises:
            ValueError (step, message): A step failed; nothing later ran.
        """
        grant: dict[str, Any] = {}
        steps: tuple[tuple[str, str, Callable[[], bool]], ...] = (
            ("pair", "join.step.pair", lambda: transport.pair(grant)),
            ("primary", "join.step.primary", lambda: cls._pin(transport, grant, expected_node_id)),
            ("model", "join.step.model", lambda: transport.sync_model(grant.get("model"))),
            ("check", "join.step.check", transport.check),
        )
        if progress:
            progress(TEXT["join.step.redeem"])
        redeemed = cls._attempt("redeem", lambda: transport.redeem(code))
        if not redeemed:
            raise cls._error("redeem", TEXT["join.refused"])
        grant.update(redeemed)
        cls._check_primary(grant, expected_node_id)  # before pair: nothing is authorized yet
        for step, key, action in steps:
            if progress:
                progress(TEXT[key])
            if not cls._attempt(step, action):
                raise cls._error(step, TEXT["join.failed_step"].format(step=TEXT[key]))
        return TEXT["join.done"].format(primary=grant.get("name") or grant.get("node_id", ""))

    @classmethod
    def _check_primary(cls, grant: dict[str, Any], expected: str) -> str:
        """The primary's node id from the grant, valid and equal to the QR's; else a failure."""
        node_id = str(grant.get("node_id") or "").strip()
        if not node_id or not NODE_ID.fullmatch(node_id):
            raise cls._error(
                "primary", TEXT["join.failed_step"].format(step=TEXT["join.step.primary"])
            )
        if expected and node_id != expected:
            raise cls._error("primary", TEXT["join.wrong_primary"])
        return node_id

    @classmethod
    def _pin(cls, transport: JoinTransport, grant: dict[str, Any], expected: str) -> bool:
        transport.set_primary(cls._check_primary(grant, expected))
        return True

    @staticmethod
    def _error(step: str, message: str) -> ValueError:
        """The one failure type: a ValueError whose args are (step, user-facing message)."""
        return ValueError(step, message)

    @classmethod
    def _attempt(cls, step: str, action: Callable[[], T]) -> T:
        """Run one step; a transport exception is a failed step, never a crash or a leak."""
        try:
            return action()
        except ValueError:
            raise
        except Exception as error:
            detail = type(error).__name__
            raise cls._error(
                step, TEXT["join.failed"].format(step=TEXT[f"join.step.{step}"], detail=detail)
            ) from error
