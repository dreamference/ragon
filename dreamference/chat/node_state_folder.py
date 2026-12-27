r"""The state folder of this machine's node, whatever its name.

A node's supervisor writes `sidecars-state.json` there. `--state-dir` gives the folder any name; `node` is
only the usual one, and beside a service with another folder it may be another service's
(tracker #2182, #4320). The launcher and the web server have the same rule in
ragon-rs/supervisor/src/node_state_folder.rs; both sides run ragon-rs/vectors/node-state-folder.json.
"""

import os
import re
import sys
from collections.abc import Sequence
from pathlib import Path
from typing import Any, Final

from dreamference.chat.telegram_bridge_sidecar import WINDOWS_PLATFORM_PREFIX

STATE_DIR_VAR: Final[str] = "RAGON_NODE_STATE_DIR"
USUAL: Final[str] = "node"
SERVICES_KEY: Final[str] = r"SYSTEM\CurrentControlSet\Services"
# Below `%ProgramFiles%`; ragon-rs/supervisor/src/start_guard.rs has the same.
WINDOWS_RESCUE: Final[str] = r"Ragon-Generations\ragon-rescue.exe"
STATE_OPTION: Final[str] = "--state-dir"
ENGINE_FOLLOWS: Final[str] = "--"
NODE_WORDS: Final[tuple[str, ...]] = ("server", "run", "--service")
# Backslashes count only before a quote: there, two are one, and an odd one makes the quote a letter.
PIECE: Final[re.Pattern[str]] = re.compile(r'(\\*)"|([ \t]+)|([^ \t"\\]+|\\+)')


class NodeStateFolder:
    """Finds the folder in which this machine's supervisor keeps its state."""

    @classmethod
    def find(cls, root: Path, *, supervised: bool) -> Path | None:
        """The state folder of the node with its data in `root`.

        Args:
            root: The node's data folder; for a person's command, the usual one.
            supervised: The supervisor of that data started this program.

        Returns:
            Path | None: The folder; None when it is not known which service it is.
        """
        named = os.environ.get(STATE_DIR_VAR)
        try:
            services = [] if named else cls._services()
        except OSError:
            return None
        rescue = str(Path(os.environ.get("ProgramFiles", ""), WINDOWS_RESCUE))  # noqa: SIM112
        return cls.judge(root, named, services, supervised=supervised, rescue=rescue)

    @classmethod
    def judge(
        cls,
        root: Path,
        named: str | None,
        services: Sequence[tuple[str, str | None]],
        *,
        supervised: bool,
        rescue: str,
    ) -> Path | None:
        """Decide it from what is known.

        Args:
            root: As for `find`.
            named: The folder that the supervisor named to this program.
            services: Each Windows service with its command line; None when that may not be read.
            supervised: As for `find`. A service with its folder elsewhere is then another one, while a
                person's command means the machine's one service, wherever its folder is.
            rescue: The program of update rollback, which may stand before a service's own line.

        Returns:
            Path | None: As for `find`.
        """
        if named:
            return Path(named)
        states: list[Path] = []
        for name, line in services:
            if line is None:
                return None  # it may be a node
            words = cls._node_words(name, line, rescue)
            if words is None:
                continue
            state = cls._state_of(words, root)
            if state is None:
                return None
            states.append(state)
        if len(states) == 1 and not supervised:
            return states[0]
        here = [state for state in states if state.parent == root]
        if len(here) > 1:
            return None
        return here[0] if here else root / USUAL

    @classmethod
    def _node_words(cls, name: str, line: str, rescue: str) -> list[str] | None:
        """A node service's own options, without the engine's; None for any other service."""
        guard = f'"{rescue}" --start={name} -- '
        if line[: len(guard)].lower() == guard.lower():
            line = line[len(guard) :]
        words = cls.split(line)
        for at in range(len(words)):
            if tuple(words[at : at + len(NODE_WORDS)]) == NODE_WORDS:
                own = words[at + len(NODE_WORDS) :]
                return own[: own.index(ENGINE_FOLLOWS)] if ENGINE_FOLLOWS in own else own
        return None

    @staticmethod
    def _state_of(words: list[str], root: Path) -> Path | None:
        if STATE_OPTION not in words:
            return root / USUAL
        value = words[words.index(STATE_OPTION) + 1 :]
        return Path(value[0]) if value else None

    @staticmethod
    def split(line: str) -> list[str]:
        """The words of a Windows command line, as `CommandLineToArgvW` reads them."""
        words: list[str] = []
        word: str | None = None
        quoted = False
        for slashes, blank, text in (match.groups() for match in PIECE.finditer(line)):
            if slashes is not None:
                word = (word or "") + slashes[: len(slashes) // 2]
                if len(slashes) % 2:
                    word += '"'
                else:
                    quoted = not quoted
            elif blank and not quoted:
                if word is not None:
                    words.append(word)
                word = None
            else:
                word = (word or "") + (blank or text)
        return words if word is None else [*words, word]

    @classmethod
    def _services(cls) -> list[tuple[str, str | None]]:
        """The installed Windows services; empty on any other system.

        Raises:
            OSError: The services may not be listed.
        """
        if not sys.platform.startswith(WINDOWS_PLATFORM_PREFIX):
            return []
        try:
            import winreg as registry
        except ImportError:  # a test that only says that this is Windows
            return []
        winreg: Any = registry  # its names are known to a type checker on Windows only
        found: list[tuple[str, str | None]] = []
        with winreg.OpenKey(winreg.HKEY_LOCAL_MACHINE, SERVICES_KEY) as services:
            while (name := cls._name(winreg, services, len(found))) is not None:
                found.append((name, cls._line(winreg, services, name)))
        return found

    @staticmethod
    def _line(winreg: Any, services: Any, name: str) -> str | None:  # noqa: ANN401 - the module
        """The command line of a service, empty where it has none; None when it may not be read."""
        try:
            with winreg.OpenKey(services, name) as service:
                return str(winreg.QueryValueEx(service, "ImagePath")[0])
        except FileNotFoundError:
            return ""
        except OSError:
            return None

    @staticmethod
    def _name(winreg: Any, services: Any, index: int) -> str | None:  # noqa: ANN401 - the module
        """The name of a service by its number; None past the last one."""
        try:
            return str(winreg.EnumKey(services, index))
        except OSError as error:
            if getattr(error, "winerror", None) in (None, 259):  # ERROR_NO_MORE_ITEMS
                return None
            raise
