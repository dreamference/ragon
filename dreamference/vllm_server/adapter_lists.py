"""The lists of adapters the model gates of this machine serve: one per gate, one reader.

A gate is known by its public port, and its list is `adapters-<port>.json` in the folder all gates
share. A start writes and withdraws the list of its own port only, so it never ends what another
gate serves. Before the lists had ports there was one, `adapters.json`: a gate started then still
reads it, so no start removes it.

`read` has three answers: there is none, its record, or an `UnknownListError`. The last is never
taken for the first: what a list that cannot be read may name is kept. The gate itself reads its
list with the same function (`ModelGateAdapters.read_list`).
"""

import re
from pathlib import Path
from typing import Any, Final

from dreamference.vllm_server.model_gate_adapters import LIST_FILE, ModelGateAdapters
from dreamference.vllm_server.unknown_list_error import UnknownListError

LIBRARY_FIELD: Final[str] = "library"  # the folder of the start that wrote the list
TOKEN: Final[re.Pattern[str]] = re.compile(r"[0-9a-f]{16}")
PORT_LIST: Final[re.Pattern[str]] = re.compile(r"adapters-[0-9]{1,5}\.json")

Stamp = tuple[int, int, int]
NOT_KNOWN: Final[Stamp] = (-1, -1, -1)


class AdapterLists:
    """Finds and reads the gates' lists."""

    @staticmethod
    def name_for(port: int) -> str:
        """The list of the gate on a public port."""
        return f"adapters-{port}.json"

    @staticmethod
    def read(path: Path) -> dict[str, Any] | None:
        """One list.

        Args:
            path: The list's file.

        Returns:
            dict[str, Any] | None: Its record, with a dict of `adapters`; None when there is none.

        Raises:
            UnknownListError: It cannot be read, or it is not a list.
        """
        try:
            record = ModelGateAdapters.read_list(path)
        except (OSError, ValueError) as error:
            raise UnknownListError(f"{path} cannot be read ({error})") from error
        if record is None:
            return None
        token = record.get(LIBRARY_FIELD, "0" * 16)
        if not isinstance(token, str) or TOKEN.fullmatch(token) is None:
            raise UnknownListError(f"{path} names a library that is not this gate's")
        return record

    @classmethod
    def every(cls, gate_dir: Path) -> dict[Path, dict[str, Any]]:
        """The lists of all gates, the one from before the ports included.

        Args:
            gate_dir: The folder the gates share.

        Returns:
            dict[Path, dict[str, Any]]: The records by file.

        Raises:
            UnknownListError: One of them, or which there are, is not known.
        """
        try:
            names = [path.name for path in gate_dir.iterdir()]
        except FileNotFoundError:
            return {}
        except OSError as error:
            raise UnknownListError(f"{gate_dir} cannot be listed ({error})") from error
        found = {}
        for name in sorted(names):
            if name == LIST_FILE or PORT_LIST.fullmatch(name):
                record = cls.read(gate_dir / name)
                if record is not None:
                    found[gate_dir / name] = record
        return found

    @staticmethod
    def stamp(path: Path) -> Stamp | None:
        """What changes when a list is written again.

        Args:
            path: The list's file.

        Returns:
            Stamp | None: None when there is no list, `NOT_KNOWN` when that cannot be told.
        """
        try:
            status = path.stat()
        except FileNotFoundError:
            return None
        except OSError:
            return NOT_KNOWN
        return status.st_ino, status.st_mtime_ns, status.st_size


__all__ = ["LIBRARY_FIELD", "TOKEN", "AdapterLists", "Stamp"]
