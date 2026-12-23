"""The keys a node signs its thinking blocks with (RAGON_CLAUDE_API §6.2, CL-27).

Copied beside `model_gate_service.py` into the gate's container (standard library only) and loaded
by `model_gate_claude_route.py`. The keys are this node's own: a block made by another node of the
group does not verify here, and is dropped and named like any other foreign one.
"""

import base64
import binascii
import contextlib
import hashlib
import hmac
import json
import os
import secrets
import time
from pathlib import Path
from typing import Final

# The gate's state root is read-only in its container; this folder of it is not.
RUNTIME_DIR: Final[str] = "runtime"
KEYS_FILE: Final[str] = "claude-thinking-keys.json"
DAY_S: Final[float] = 86400.0
# A key signs for a month and is accepted for a week more (CL-27).
SIGNS_FOR_S: Final[float] = 30 * DAY_S
ACCEPTED_FOR_S: Final[float] = 37 * DAY_S
MARK: Final[bytes] = b"rg1"
KEY_ID_BYTES: Final[int] = 4
KEY_BYTES: Final[int] = 32
# What the signature is over begins with this, so the key signs nothing else by accident.
PURPOSE: Final[bytes] = b"ragon thinking block\x00"


class ThinkingKeys:
    """The node's signing keys, kept in the gate's writable folder."""

    # Seam the tests replace.
    now = staticmethod(time.time)

    def __init__(self, state_dir: str) -> None:
        """Set up the keys; none is made before the first signature.

        Args:
            state_dir: The gate's state folder.
        """
        self.state_dir = Path(state_dir)
        self.keys: dict[bytes, tuple[bytes, float]] = {}  # id -> the key and when it was made

    def path(self) -> Path:
        """The keys' file."""
        folder = self.state_dir / RUNTIME_DIR
        root = folder if folder.is_dir() and not folder.is_symlink() else self.state_dir
        return root / KEYS_FILE

    def load(self) -> None:
        """Adds the file's keys, which another gate of this node may have written."""
        try:
            rows = json.loads(self.path().read_text(encoding="utf-8"))["keys"]
            found = {
                bytes.fromhex(row["id"]): (bytes.fromhex(row["key"]), float(row["made"]))
                for row in rows
            }
        except (OSError, ValueError, TypeError, KeyError, RecursionError):
            return  # No keys yet, or none that can be read: old blocks are dropped (C0.7).
        self.keys |= {
            name: entry
            for name, entry in found.items()
            if len(name) == KEY_ID_BYTES and len(entry[0]) == KEY_BYTES
        }

    def save(self) -> None:
        """Writes the keys, readable by the gate's user only; a folder without room is lived with."""
        path = self.path()
        rows = [
            {"id": name.hex(), "key": key.hex(), "made": made}
            for name, (key, made) in self.keys.items()
        ]
        part = path.with_name(f"{path.name}.{secrets.token_hex(4)}")
        with contextlib.suppress(OSError):
            try:
                with os.fdopen(
                    os.open(part, os.O_WRONLY | os.O_CREAT | os.O_EXCL, 0o600), "w"
                ) as file:
                    json.dump({"keys": rows}, file)
                part.replace(path)
            finally:
                part.unlink(missing_ok=True)

    def signing(self) -> tuple[bytes, bytes]:
        """The id and the key that sign now; a new one each month."""
        for reload in (True, False):
            fresh = [
                (made, name)
                for name, (_, made) in self.keys.items()
                if 0 <= self.now() - made < SIGNS_FOR_S
            ]
            if fresh:
                name = max(fresh)[1]
                return name, self.keys[name][0]
            if reload:
                self.load()
        name, key = secrets.token_bytes(KEY_ID_BYTES), secrets.token_bytes(KEY_BYTES)
        now = self.now()
        self.keys = {
            old: entry for old, entry in self.keys.items() if now - entry[1] < ACCEPTED_FOR_S
        } | {name: (key, now)}
        self.save()
        return name, key

    @classmethod
    def digest(cls, key: bytes, text: str) -> bytes:
        """The signature's own bytes for a text, as it is read back from the wire."""
        return hmac.new(key, PURPOSE + text.encode("utf-8", "replace"), hashlib.sha256).digest()

    def sign(self, text: str) -> str:
        """The signature of a block's text as it is sent."""
        name, key = self.signing()
        return base64.b64encode(MARK + name + self.digest(key, text)).decode("ascii")

    def verifies(self, text: object, signature: object) -> bool:
        """Whether a block is one this node made, unchanged and not too old."""
        if not isinstance(text, str) or not isinstance(signature, str):
            return False
        try:
            data = base64.b64decode(signature.encode("ascii"), validate=True)
        except (UnicodeEncodeError, binascii.Error):
            return False
        if not data.startswith(MARK):
            return False
        name, given = data[len(MARK) :][:KEY_ID_BYTES], data[len(MARK) + KEY_ID_BYTES :]
        if name not in self.keys:
            self.load()
        key, made = self.keys.get(name, (b"", 0.0))
        if not key or self.now() - made >= ACCEPTED_FOR_S:
            return False
        return hmac.compare_digest(given, self.digest(key, text))
