"""The one reader of what remote access keeps on disk: absent, usable, or there and unusable.

Absent is None. Usable is the content. Everything else (no right to read it, cut off in the middle, no
JSON object, a number JSON does not have) is a `RemoteRecordError` that names the file and the reason,
so that no caller takes it for absent and makes, drops or overwrites anything. The native programs
have the same reader (`ragon-rs/remote-node/src/record_fault.rs`).
"""

import os
from pathlib import Path
from typing import Any, Final

from dreamference.remote import stored_json
from dreamference.remote.remote_record_error import RemoteRecordError

# Fields of `remote.json` that hold text, or a flag, whenever they are there (`box_fault`, natively).
TEXTS: Final[tuple[str, ...]] = ("ssh", "overlay_name", "overlay_domain", "ca_scope", "relay_name")
FLAGS: Final[tuple[str, ...]] = ("node_peer", "peer_check_pending")


class RemoteRecord:
    """Reads one file and tells the three answers apart."""

    @staticmethod
    def text(path: Path) -> str | None:
        """A file's text.

        Args:
            path: The file.

        Returns:
            str | None: The text, or None when there is no such file.

        Raises:
            RemoteRecordError: It is there and cannot be read as text.
        """
        try:
            return path.read_text(encoding="utf-8")
        except FileNotFoundError as error:
            if os.path.lexists(path):
                raise RemoteRecordError(f"{path} cannot be read: it is a broken link") from error
            return None
        except UnicodeError as error:
            raise RemoteRecordError(f"{path} cannot be read: it is not UTF-8 text") from error
        except OSError as error:
            why = error.strerror or type(error).__name__
            raise RemoteRecordError(f"{path} cannot be read: {why}") from error

    @classmethod
    def secret(cls, path: Path) -> str | None:
        """A secret's text without the white space around it.

        Args:
            path: The file.

        Returns:
            str | None: The secret, or None when there is no such file.

        Raises:
            RemoteRecordError: It is there and cannot be read, or holds nothing.
        """
        text = cls.text(path)
        if text is None:
            return None
        if not text.strip():
            raise RemoteRecordError(f"{path} cannot be used: it is empty")
        return text.strip()

    @classmethod
    def json_object(cls, path: Path) -> dict[str, Any] | None:
        """A JSON object; its numbers keep their spelling (`stored_json`).

        Args:
            path: The file.

        Returns:
            dict[str, Any] | None: The object, or None when there is no such file.

        Raises:
            RemoteRecordError: It is there and cannot be read, or holds no JSON object.
        """
        text = cls.text(path)
        if text is None:
            return None
        try:
            value = stored_json.loads(text)
        except (ValueError, RecursionError) as error:
            raise RemoteRecordError(f"{path} cannot be used: it is not JSON ({error})") from error
        if not isinstance(value, dict):
            raise RemoteRecordError(f"{path} cannot be used: it is not a JSON object")
        return value

    @classmethod
    def box(cls, path: Path) -> dict[str, Any] | None:
        """`remote.json`, whose fields about the box and this node hold what they should.

        The hooks fields are not judged: `RemoteHooks` does it, and `remote hooks off` works over them.

        Args:
            path: The file.

        Returns:
            dict[str, Any] | None: The record, or None when there is no such file.

        Raises:
            RemoteRecordError: It is there and cannot be used.
        """
        value = cls.json_object(path)
        if value is None:
            return None
        name = value.get("dns_name")
        odd = [] if isinstance(name, str) and name.strip() else ["dns_name"]
        odd += [key for key in TEXTS if key in value and not isinstance(value[key], str)]
        odd += [key for key in FLAGS if key in value and not isinstance(value[key], bool)]
        if odd:
            raise RemoteRecordError(f"{path} cannot be used: {odd[0]} is malformed or missing")
        return value


__all__ = ["RemoteRecord"]
