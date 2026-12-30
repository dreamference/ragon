"""The one question set-up asks on a node alone: where the forge's nightly backup goes.

A fleet of several nodes needs no answer: the backup goes to another node. A node alone keeps it
on its own disk, which a disk failure takes with the forge, unless somebody names another place.
"""

import sys
from pathlib import Path
from typing import Final

from dreamference.forge.forge_backup import ForgeBackup
from dreamference.forge.forge_settings import ForgeSettings

ASKED: Final[str] = "backup-question-asked"
QUESTION: Final[str] = (
    "💾 The code forge backs itself up every night. This node is alone, so choose a place outside "
    "its main disk: a folder on a USB disk or on a network share."
)
PROMPT: Final[str] = "Backup folder (empty: keep the backup on this disk): "
TRIES: Final[int] = 3


class ForgeBackupQuestion:
    """Asks once for a backup folder outside the main disk."""

    @classmethod
    def ask(cls, yes: bool = False) -> None:
        """Ask for the backup folder when this node is alone and somebody is at the terminal.

        Args:
            yes: The set-up runs unattended, so nothing is asked.
        """
        if yes or not cls._due():
            return
        print(QUESTION)
        for _ in range(TRIES):
            try:
                answer = input(PROMPT).strip()
            except EOFError:
                answer = ""
            if not answer:
                break
            try:
                ForgeBackup.configure(folder=Path(answer))
            except (OSError, RuntimeError, ValueError) as error:
                print(f"❌ {error}")
                continue
            print(f"✅ The nightly backup goes to {ForgeBackup.configured_destination()[1]}.")
            break
        ForgeSettings.write_secret(ASKED, "1")
        _, warning = ForgeBackup.destination_warning()
        if warning:
            print(f"⚠️  {warning}")

    @classmethod
    def _due(cls) -> bool:
        """Tell whether the question has a reader, a reason and no answer yet.

        Returns:
            bool: Whether to ask.
        """
        from dreamference.advisor.serve_only import AdvisorServeOnly
        from dreamference.node.node_pairing import NodePairing
        from dreamference.node.node_primary_only import NodePrimaryOnly

        return (
            sys.stdin.isatty()
            and sys.stdout.isatty()
            and ForgeSettings.read_secret(ASKED) is None
            and not ForgeBackup.configured_destination()[0]
            and NodePrimaryOnly.primary() is None
            and not NodePairing.paired()
            and not AdvisorServeOnly.on()
        )
