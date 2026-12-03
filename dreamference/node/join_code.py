"""Node join by one-time code (specs/DREAMFERENCE_RAGON_ADMIN_UI.md, row A11, RQ-15.1).

The primary mints a code (`JoinCode.mint`); the new box types or scans it (`JoinCode.payload` is
what the QR carries) and runs `JoinCode.join`, which redeems the code on the primary, pairs, pins
the primary, syncs the model and checks the result. The code is a secret (it lets a box in), so:

- only a salted hash of the code is stored on the primary, never the code itself;
- a code works once: redeeming deletes it before anything else happens, whatever follows;
- a code expires (at most one hour);
- a wrong code is refused, never says whether a code exists, and after `MAX_FAILURES` wrong tries
  every open code is withdrawn (the new box mints again);
- the comparison is constant time.

Everything the steps need from the world (the primary, the pairing, the settings, the model
sync, the check) arrives through `Any`, so tests need no ssh, mDNS or network.
"""

import hashlib
import hmac
import json
import os
import secrets
import time
from collections.abc import Callable
from pathlib import Path
from typing import Any, Final, TypeVar

from dreamference.node.join_transport import JoinTransport

T = TypeVar("T")
MAX_TTL_S: Final[int] = 3600
DEFAULT_TTL_S: Final[int] = 600
MAX_FAILURES: Final[int] = 5
CODE_GROUPS: Final[int] = 4
GROUP_LEN: Final[int] = 4
ALPHABET: Final[str] = "ABCDEFGHJKMNPQRSTUVWXYZ23456789"  # no 0/O/1/I/L
PAYLOAD_PREFIX: Final[str] = "ragon-join:"
SEPARATOR: Final[str] = "#"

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
    "join.done": "This node has joined {primary}.",
}


class JoinCode:
    """The code store on the primary and the join sequence on the new box."""

    @classmethod
    def path(cls) -> Path:
        """Where the open codes are kept (hashes only)."""
        base = Path(os.environ.get("XDG_CONFIG_HOME") or Path.home() / ".config")
        return base / "dreamference" / "join-codes.json"

    @classmethod
    def _load(cls) -> dict[str, Any]:
        try:
            data = json.loads(cls.path().read_text())
        except (OSError, ValueError):
            return {"failures": 0, "codes": []}
        if not isinstance(data, dict) or not isinstance(data.get("codes"), list):
            return {"failures": 0, "codes": []}
        data["failures"] = int(data.get("failures") or 0)
        return data

    @classmethod
    def _save(cls, data: dict[str, Any]) -> None:
        path = cls.path()
        path.parent.mkdir(parents=True, exist_ok=True)
        staging = path.with_name(f".{path.name}.{os.getpid()}.tmp")
        fd = os.open(staging, os.O_WRONLY | os.O_CREAT | os.O_TRUNC, 0o600)
        with os.fdopen(fd, "w") as handle:
            handle.write(json.dumps(data))
        staging.replace(path)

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
        data = cls._load()
        data["failures"] = 0
        data["codes"] = [c for c in data["codes"] if c.get("expires", 0) > current]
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
    def payload(cls, code: str, address: str) -> str:
        """The text a QR carries: the primary's address and the code."""
        return f"{PAYLOAD_PREFIX}{address}{SEPARATOR}{code}"

    @classmethod
    def parse_payload(cls, text: str) -> tuple[str, str] | None:
        """Split a scanned payload into (address, code), or None when it is not one."""
        if not text.startswith(PAYLOAD_PREFIX) or SEPARATOR not in text:
            return None
        address, _, code = text[len(PAYLOAD_PREFIX) :].partition(SEPARATOR)
        return (address, code) if address and code else None

    @classmethod
    def redeem(cls, code: str, now: Callable[[], float] = time.time) -> dict[str, Any] | None:
        """Redeem a code on the primary: the grant on success, None on any refusal.

        A matching, unexpired code is removed before this returns, so a second use fails. After
        `MAX_FAILURES` wrong tries every open code is withdrawn. The refusal is the same for a
        wrong, expired and used code.
        """
        data = cls._load()
        current = now()
        if data["failures"] >= MAX_FAILURES:
            return None
        match: dict[str, Any] | None = None
        for entry in data["codes"]:
            same = hmac.compare_digest(
                entry.get("hash", ""), cls._digest(entry.get("salt", ""), code)
            )
            if same and entry.get("expires", 0) > current:
                match = entry
        if match is None:
            data["failures"] += 1
            if data["failures"] >= MAX_FAILURES:
                data["codes"] = []
            cls._save(data)
            return None
        data["codes"] = [c for c in data["codes"] if c is not match]
        data["failures"] = 0
        cls._save(data)
        return {"model": match.get("model")}

    @classmethod
    def join(
        cls, code: str, transport: JoinTransport, progress: Callable[[str], None] | None = None
    ) -> str:
        """Run the join on the new box.

        Returns:
            The user-facing success line.

        Raises:
            ValueError (step, message): A step failed; nothing later ran.
        """
        grant: dict[str, Any] = {}
        steps: tuple[tuple[str, str, Callable[[], bool]], ...] = (
            ("pair", "join.step.pair", lambda: transport.pair(grant)),
            ("primary", "join.step.primary", lambda: cls._pin(transport, grant)),
            ("model", "join.step.model", lambda: transport.sync_model(grant.get("model"))),
            ("check", "join.step.check", transport.check),
        )
        if progress:
            progress(TEXT["join.step.redeem"])
        redeemed = cls._attempt("redeem", lambda: transport.redeem(code))
        if not redeemed:
            raise cls._error("redeem", TEXT["join.refused"])
        grant.update(redeemed)
        for step, key, action in steps:
            if progress:
                progress(TEXT[key])
            if not cls._attempt(step, action):
                raise cls._error(step, TEXT["join.failed"].format(step=step, detail=""))
        return TEXT["join.done"].format(primary=grant.get("name") or grant.get("node_id", ""))

    @classmethod
    def _pin(cls, transport: JoinTransport, grant: dict[str, Any]) -> bool:
        transport.set_primary(str(grant.get("node_id", "")))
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
            raise cls._error(step, TEXT["join.failed"].format(step=step, detail=detail)) from error
