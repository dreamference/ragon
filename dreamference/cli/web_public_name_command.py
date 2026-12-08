"""`ragon-admin web public name claim|update|release`: the project's free subdomain (PW-17 to PW-19).

The work is done by the `ragon-name` binary (`ragon-rs/names`, installed beside `ragon`). This module
resolves the air-gap level with the one reader, refuses at `on` before anything is run (so before
any connection), and runs the binary with the level it resolved. Anything the reader cannot answer
counts as `on`. The binary itself treats a level that is not the word `off` as `on` too.
"""

import os
import pathlib
import subprocess
import sys
from typing import Final

from dreamference.runner.codex_branded_builder import INSTALL_DIR

NAME_BINARY: Final[str] = "ragon-name"
LEVEL_OFF: Final[str] = "off"
GROUP: Final[tuple[str, str]] = ("public", "name")
SERVICE_ENV: Final[str] = "RAGON_NAME_SERVICE"
USAGE: Final[str] = (
    "usage: ragon-admin web public name claim <name> --address <ip> | update --address <ip> | release"
    " [--service https://<host>]"
)
REFUSAL: Final[str] = (
    "the name service is not used while /airgapped is on; turn it off to claim, update or release a name"
)
USAGE_EXIT: Final[int] = 2
REFUSED_EXIT: Final[int] = 1
RUN_TIMEOUT_SECONDS: Final[int] = 60


class WebPublicNameCommand:
    """Runs `ragon-admin web public name ...`."""

    @classmethod
    def matches(cls, words: list[str]) -> bool:
        """Whether the words after `web` are this group.

        Args:
            words: The arguments after `ragon-admin web`.

        Returns:
            bool: True for `public name ...`.
        """
        return tuple(words[:2]) == GROUP

    @classmethod
    def executable(cls) -> str | None:
        """Locates the installed `ragon-name`, beside `ragon`.

        Returns:
            str | None: Absolute path, or None when it has not been built.
        """
        path = pathlib.Path(INSTALL_DIR) / "bin" / NAME_BINARY
        return str(path) if path.is_file() and os.access(path, os.X_OK) else None

    @classmethod
    def airgapped_off(cls) -> bool:
        """Whether the air-gap level resolves to `off`; any failure to resolve is `on`.

        Returns:
            bool: True only for an explicit `off`.
        """
        try:
            from dreamference.config.dreamference_config import DreamferenceConfig

            return DreamferenceConfig.resolve_airgapped_level() == LEVEL_OFF
        except Exception:  # noqa: BLE001 - fail closed on any resolver failure
            return False

    @classmethod
    def run(cls, words: list[str]) -> int:
        """Runs one `public name` command.

        Args:
            words: The arguments after `ragon-admin web` (starting with `public name`).

        Returns:
            int: The exit code.
        """
        rest = words[2:]
        if not rest or rest[0] not in ("claim", "update", "release"):
            print(USAGE, file=sys.stderr)
            return USAGE_EXIT
        if not cls.airgapped_off():
            print(REFUSAL, file=sys.stderr)
            return REFUSED_EXIT
        binary = cls.executable()
        if binary is None:
            print(
                f"{NAME_BINARY} is not installed on this machine",
                file=sys.stderr,
            )
            return REFUSED_EXIT
        try:
            return subprocess.run(
                [binary, "--airgapped", LEVEL_OFF, *rest], check=False, timeout=RUN_TIMEOUT_SECONDS
            ).returncode
        except (OSError, subprocess.TimeoutExpired) as error:
            print(f"{NAME_BINARY} failed: {error}", file=sys.stderr)
            return REFUSED_EXIT
