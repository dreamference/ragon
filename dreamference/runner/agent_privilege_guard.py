"""No agent reaches `sudo`: the no-new-privileges flag on every agent launch (spec RQ-9.2, row A68).

A process with `PR_SET_NO_NEW_PRIVS` set cannot gain privilege through a setuid binary, so `sudo` (and
the admin helper behind it) refuses it. Every Work-mode tool, agent sandbox, Night Shift and SWE-bench
agent launch takes its argv from here.
"""

from __future__ import annotations

import shutil
from typing import Final

SETPRIV: Final[str] = "setpriv"
SETPRIV_ARGS: Final[tuple[str, ...]] = ("--no-new-privs", "--")
DOCKER_OPTION: Final[tuple[str, ...]] = ("--security-opt", "no-new-privileges")
UNIT_PROPERTY: Final[tuple[str, ...]] = ("-p", "NoNewPrivileges=yes")
NO_NEW_PRIVS_ARG: Final[str] = "--no-new-privs"
DOCKER_TEXT: Final[str] = "--security-opt no-new-privileges"
UNIT_FLAG: Final[str] = "NoNewPrivileges=yes"
REFUSAL: Final[str] = (
    'sudo: The "no new privileges" flag is set, which prevents sudo from running as root.'
)


class AgentPrivilegeGuard:
    """Builds the launch argv fragments that set no-new-privileges."""

    @classmethod
    def process_prefix(cls) -> list[str]:
        """Returns the command prefix that sets the flag on the process it starts.

        Returns:
            list[str]: `setpriv --no-new-privs --`, or an empty list where `setpriv` is not installed
            (the bubblewrap and container launches set the flag on their own).
        """
        if shutil.which(SETPRIV) is None:
            return []
        return [SETPRIV, *SETPRIV_ARGS]

    @classmethod
    def wrap(cls, command: list[str]) -> list[str]:
        """Returns `command` run under the flag.

        Args:
            command: The agent's argv.

        Returns:
            list[str]: The argv with `process_prefix()` in front.
        """
        return [*cls.process_prefix(), *command]

    @classmethod
    def docker_args(cls) -> list[str]:
        """Returns the `docker run` options that set the flag in the container."""
        return list(DOCKER_OPTION)

    @classmethod
    def unit_args(cls) -> list[str]:
        """Returns the `systemd-run` options that set the flag on a service unit (not valid for `--scope`)."""
        return list(UNIT_PROPERTY)

    @classmethod
    def sets_flag(cls, argv: list[str]) -> bool:
        """Tells whether a launch argv carries the flag in any of the three forms.

        Args:
            argv: A full launch command.

        Returns:
            bool: True when `setpriv --no-new-privs`, `--security-opt no-new-privileges` or
            `NoNewPrivileges=yes` is present.
        """
        text = " ".join(argv)
        return NO_NEW_PRIVS_ARG in argv or DOCKER_TEXT in text or UNIT_FLAG in argv
