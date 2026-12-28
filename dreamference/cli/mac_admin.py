"""`ragon-admin` on an installed Mac node: the advisor's commands and no others."""

import os
import sys
from collections.abc import Sequence
from typing import Final

from dreamference.cli.advisor_command import AdvisorCommand
from dreamference.config.setup_logging import command_span, setup_logging

ADVISOR: Final[str] = "advisor"
HELP: Final[tuple[list[str], ...]] = ([], ["-h"], ["--help"])
USAGE_EXIT: Final[int] = 2
INTERRUPTED: Final[int] = 130
ONLY_ADVISOR: Final[str] = (
    "On a Mac node ragon-admin has the advisor's commands only: "
    "ragon-admin advisor {setup,status,remove}.\n"
    "Its other commands (server, node, forge, searxng and the rest) are for Linux nodes. "
    "Here the model server is `ragon server`, and pairing is `ragon node`."
)
NOT_ROOT: Final[str] = (
    "❌ Run ragon-admin without sudo, as the user who paired the Macs: the pairing and the setup are in that "
    "user's home. It asks for the administrator's password itself. Nothing was changed."
)


class MacAdmin:
    """The entry of the Mac package's `bin/ragon-admin`."""

    @staticmethod
    def run(argv: Sequence[str]) -> int:
        """Runs one command.

        Args:
            argv: The words after `ragon-admin`.

        Returns:
            int: As `AdvisorCommand.run`; 2 for a command that a Mac node does not have.
        """
        words = list(argv)
        if words[:1] != [ADVISOR]:
            print(ONLY_ADVISOR)
            return 0 if words in HELP else USAGE_EXIT
        if os.geteuid() == 0:
            print(NOT_ROOT)
            return 1
        try:
            setup_logging("admin")
            with command_span():
                return AdvisorCommand.run(words[1:])
        except KeyboardInterrupt:
            return INTERRUPTED


if __name__ == "__main__":
    sys.exit(MacAdmin.run(sys.argv[1:]))
