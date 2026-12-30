"""Receive a nightly forge backup over the existing paired-node command channel."""

import sys
from typing import Final

from dreamference.forge.forge_backup import ForgeBackup

RECEIVE: Final[str] = "forge-backup-receive"
REFUSED: Final[int] = 2


class ForgeServe:
    """Store backup sets on a paired node without starting a forge there."""

    @classmethod
    def serve(cls, operation: str, arguments: list[str]) -> int:
        """Accept only a backup stream and its set name."""
        from dreamference.advisor.serve_only import NO_FORGE, AdvisorServeOnly

        if operation != RECEIVE or len(arguments) != 1:
            sys.stderr.write("refused: the paired forge command only receives backups.\n")
            return REFUSED
        if AdvisorServeOnly.on():
            sys.stderr.write(f"{NO_FORGE}\n")
            return REFUSED
        return ForgeBackup.receive(arguments[0], sys.stdin.buffer)
