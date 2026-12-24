"""The keys a node signs its thinking blocks with (RAGON_CLAUDE_API §6.2, CL-27).

Copied beside `model_gate_service.py` into the gate's container (standard library only) and loaded
by `model_gate_claude_route.py`.

The primary's keys are the group's. It hands them to its nodes with the question for their report
(`for_node`, `adopt`; the link is mutual TLS), and a node signs with them while it has them. So a
block made by one node of the group verifies on the others. A node's own keys sign before the first
hand-over and after the group's have ended, and its earlier blocks stay good.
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
# The group's keys on a node; wiped when it leaves the group (FRONTDOOR R44).
GROUP_FILE: Final[str] = "claude-thinking-group-keys.json"
DAY_S: Final[float] = 86400.0
# A key signs for a month and is accepted for a week more (CL-27).
SIGNS_FOR_S: Final[float] = 30 * DAY_S
ACCEPTED_FOR_S: Final[float] = 37 * DAY_S
MARK: Final[bytes] = b"rg1"
KEY_ID_BYTES: Final[int] = 4
KEY_BYTES: Final[int] = 32
# A month's key and the one before it are the group's; more than this is no hand-over.
MOST_KEYS: Final[int] = 8
# What the signature is over begins with this, so the key signs nothing else by accident.
PURPOSE: Final[bytes] = b"ragon thinking block\x00"

Keys = dict[bytes, tuple[bytes, float]]  # id -> the key and when it was made


class ThinkingKeys:
    """The keys a node signs with and accepts, kept in the gate's writable folder."""

    # Seam the tests replace.
    now = staticmethod(time.time)

    def __init__(self, state_dir: str) -> None:
        """Set up the keys; none is made before the first signature.

        Args:
            state_dir: The gate's state folder.
        """
        self.state_dir = Path(state_dir)
        self.keys: Keys = {}

    def path(self, name: str = KEYS_FILE) -> Path:
        """The file of the node's own keys, or of the group's."""
        folder = self.state_dir / RUNTIME_DIR
        root = folder if folder.is_dir() and not folder.is_symlink() else self.state_dir
        return root / name

    def read(self, name: str) -> Keys:
        """The keys of a file; none when there is no file, or none that can be read."""
        try:
            rows = json.loads(self.path(name).read_text(encoding="utf-8"))["keys"]
            found = {
                bytes.fromhex(row["id"]): (bytes.fromhex(row["key"]), float(row["made"]))
                for row in rows
            }
        except (OSError, ValueError, TypeError, KeyError, RecursionError):
            return {}  # Old blocks are dropped (C0.7).
        return {
            name: entry
            for name, entry in found.items()
            if len(name) == KEY_ID_BYTES and len(entry[0]) == KEY_BYTES
        }

    def load(self) -> None:
        """Adds the file's own keys, which another gate of this node may have written."""
        self.keys |= self.read(KEYS_FILE)

    def group(self) -> Keys:
        """The group's keys that are still accepted, as the file has them now."""
        return self.accepted(self.read(GROUP_FILE))

    def accepted(self, keys: Keys) -> Keys:
        """Those of the keys that are not too old."""
        now = self.now()
        return {name: entry for name, entry in keys.items() if now - entry[1] < ACCEPTED_FOR_S}

    def save(self, name: str, keys: Keys) -> None:
        """Writes keys, readable by the gate's user only; a folder without room is lived with."""
        path = self.path(name)
        rows = [
            {"id": one.hex(), "key": key.hex(), "made": made} for one, (key, made) in keys.items()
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
        """The id and the key that sign now: the group's newest, else the node's own."""
        return self.newest(self.group()) or self.own_signing()

    def newest(self, keys: Keys) -> tuple[bytes, bytes] | None:
        """The id and the key that sign of these, None when all are too old for it."""
        now = self.now()
        fresh = [(made, name) for name, (_, made) in keys.items() if 0 <= now - made < SIGNS_FOR_S]
        return (max(fresh)[1], keys[max(fresh)[1]][0]) if fresh else None

    def own_signing(self) -> tuple[bytes, bytes]:
        """The id and the key of this node that sign now; a new one each month."""
        for reload in (True, False):
            if found := self.newest(self.keys):
                return found
            if reload:
                self.load()
        name, key = secrets.token_bytes(KEY_ID_BYTES), secrets.token_bytes(KEY_BYTES)
        self.keys = self.accepted(self.keys) | {name: (key, self.now())}
        self.save(KEYS_FILE, self.keys)
        return name, key

    # -- the group ---------------------------------------------------------------------------------

    def held(self) -> list[str]:
        """The ids of the group's keys this node has, which its report names. They are no secret."""
        return sorted(name.hex() for name in self.group())

    def for_node(self, held: list[str]) -> str:
        """The primary's keys for a node that holds the keys `held`; empty when it has them all.

        Each key goes with its age, so the clocks of the two machines need not agree.
        """
        self.own_signing()
        keys = self.accepted(self.keys)
        if set(held) == {name.hex() for name in keys}:
            return ""
        now = self.now()
        rows = [
            {"id": name.hex(), "key": key.hex(), "age": max(0.0, now - made)}
            for name, (key, made) in keys.items()
        ]
        return base64.b64encode(json.dumps(rows).encode("ascii")).decode("ascii")

    def adopt(self, handed: str) -> bool:
        """Takes the primary's keys (`for_node`) in place of the group's keys held so far.

        Returns:
            bool: False when it is not a whole hand-over; the keys held so far then stay.
        """
        now = self.now()
        keys: Keys = {}
        try:
            rows = json.loads(base64.b64decode(handed, validate=True))
            for row in rows:
                name, key, age = bytes.fromhex(row["id"]), bytes.fromhex(row["key"]), row["age"]
                if len(name) != KEY_ID_BYTES or len(key) != KEY_BYTES:
                    return False
                if not 0 <= float(age) < ACCEPTED_FOR_S:
                    return False
                keys[name] = (key, now - float(age))
        except (ValueError, TypeError, KeyError, RecursionError):
            return False
        if not 0 < len(keys) <= MOST_KEYS:
            return False
        self.save(GROUP_FILE, keys)
        return True

    @staticmethod
    def leave(state_dir: str | Path) -> None:
        """Wipes the group's keys: this machine is no node of a group, or no longer one."""
        with contextlib.suppress(OSError):
            ThinkingKeys(str(state_dir)).path(GROUP_FILE).unlink(missing_ok=True)

    # -- a block -----------------------------------------------------------------------------------

    @classmethod
    def digest(cls, key: bytes, text: str) -> bytes:
        """The signature's own bytes for a text, as it is read back from the wire."""
        return hmac.new(key, PURPOSE + text.encode("utf-8", "replace"), hashlib.sha256).digest()

    def sign(self, text: str) -> str:
        """The signature of a block's text as it is sent."""
        name, key = self.signing()
        return base64.b64encode(MARK + name + self.digest(key, text)).decode("ascii")

    def verifies(self, text: object, signature: object) -> bool:
        """Whether a block is one this node or its group made, unchanged and not too old."""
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
        key, made = self.keys.get(name) or self.group().get(name, (b"", 0.0))
        if not key or self.now() - made >= ACCEPTED_FOR_S:
            return False
        return hmac.compare_digest(given, self.digest(key, text))
