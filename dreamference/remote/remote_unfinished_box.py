"""The boxes that `remote setup` began to change, or that `remote remove` could not clean.

`remote.json` names a box only once it is set up, and a purge deletes it. Until such a box is clean, or
on record, `box-unfinished.json` says which it is, in the form that `ragon node remote` writes too:
`{"boxes": [{"dns_name": …, "ssh": …}]}`. Every caller holds the lock of `RemoteHooks`.
"""

import contextlib
from collections.abc import Iterator
from typing import Any, Final

from dreamference.remote import stored_json
from dreamference.remote.remote_box_refused_error import RemoteBoxRefusedError
from dreamference.remote.remote_record import RemoteRecord
from dreamference.remote.remote_record_error import RemoteRecordError
from dreamference.remote.remote_settings import RemoteSettings

NOTE_FILE: Final[str] = "box-unfinished.json"


class RemoteUnfinishedBox:
    """Reads and writes the note of the unfinished boxes."""

    @staticmethod
    def destination(box: dict[str, Any]) -> str:
        """Where ssh reaches a box, which is what tells two boxes apart.

        Args:
            box: A box as the note or `remote.json` names it.

        Returns:
            str: The SSH destination, the DNS name when none is given.
        """
        return str(box.get("ssh") or box["dns_name"]).strip()

    @classmethod
    def boxes(cls) -> list[dict[str, Any]]:
        """The boxes on the note.

        Returns:
            list[dict[str, Any]]: Each box; none when there is no note.

        Raises:
            RemoteRecordError: The note is there and cannot be used.
        """
        path = RemoteSettings.path(NOTE_FILE)
        note = RemoteRecord.json_object(path)
        if note is None:
            return []
        boxes = note.get("boxes")
        if not isinstance(boxes, list) or not all(cls._names_a_box(box) for box in boxes):
            raise RemoteRecordError(f"{path} cannot be used: it does not name its boxes")
        return boxes

    @staticmethod
    def _names_a_box(box: object) -> bool:
        if not isinstance(box, dict):
            return False
        name, ssh = box.get("dns_name"), box.get("ssh", "")
        return isinstance(name, str) and bool(name.strip()) and isinstance(ssh, str)

    @classmethod
    def keep(cls, boxes: list[dict[str, Any]]) -> None:
        """Writes the note with these boxes, each once; without any the note goes.

        Args:
            boxes: The boxes, as `remote.json` names one.
        """
        kept = {
            cls.destination(box): {key: box[key] for key in ("dns_name", "ssh") if box.get(key)}
            for box in boxes
        }
        if kept:
            text = stored_json.dumps({"boxes": list(kept.values())}, pretty=True) + "\n"
            RemoteSettings.write_private(NOTE_FILE, text)
        else:
            RemoteSettings.path(NOTE_FILE).unlink(missing_ok=True)

    @classmethod
    def add(cls, dns_name: str, ssh_to: str | None) -> None:
        """Notes a box before setup changes anything on it.

        Args:
            dns_name: The box's public DNS name.
            ssh_to: The user's SSH destination for the box, when not the DNS name.

        Raises:
            RemoteRecordError: The note is there and cannot be used; it may name another box.
        """
        cls.keep([*cls.boxes(), {"dns_name": dns_name, "ssh": ssh_to}])

    @classmethod
    @contextlib.contextmanager
    def changing(cls, dns_name: str, ssh_to: str | None) -> Iterator[None]:
        """Notes a box while setup changes it; a box that refuses leaves the note as it was.

        Args:
            dns_name: The box's public DNS name.
            ssh_to: The user's SSH destination for the box, when not the DNS name.

        Yields:
            None: The change runs here.

        Raises:
            RemoteBoxRefusedError: The box refused the change.
            RemoteRecordError: The note is there and cannot be used.
        """
        before = cls.boxes()
        cls.add(dns_name, ssh_to)
        try:
            yield
        except RemoteBoxRefusedError:
            cls.keep(before)
            raise

    @classmethod
    def settle(cls, record: dict[str, Any]) -> None:
        """Takes the box that `remote.json` names from now on off the note; another box stays.

        Args:
            record: The record that was just written.
        """
        cls.keep([b for b in cls.boxes() if cls.destination(b) != cls.destination(record)])


__all__ = ["NOTE_FILE", "RemoteUnfinishedBox"]
