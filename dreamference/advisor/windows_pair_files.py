"""The files of the Advisor pair that the whole Windows box shares, outside every profile.

On a native Windows node the paired login is an account of its own, and so is the stage's service.
Neither can read the profile of the person who ran the setup. What they need lies in the box's
Advisor folder, where only administrators create anything, one folder for each reader:

    pair    what the other node may ask for, readable by the paired login, which writes nowhere
"""

import json
from typing import Final

from dreamference.advisor.windows_service_manager import PAIR_FOLDER, WindowsServiceManager

PAIRED_ACCOUNT: Final = "RagonJob"  # install.ps1 `$NodeJobAccount`
OFFER_NAME: Final = "offer.json"
NEEDS_NODE: Final = (
    f"The Advisor pair needs the native Ragon node of this box and its account {PAIRED_ACCOUNT}: "
    "install that first, and run this as an administrator."
)


class WindowsPairFiles:
    """Writes what `ragon-rs/supervisor/src/advisor_answers.rs` reads."""

    def __init__(self, manager: WindowsServiceManager) -> None:
        """Args: manager: Makes the folders and sets who may read them."""
        self._manager = manager

    def offer(self, key: str, peer: str | None = None) -> None:
        """Lets the paired nodes ask this box for its half; without an offer it refuses them all.

        Args:
            key: This box's public pairing key.
            peer: The tag of the other half's key, which alone is told how the stage is. None keeps
                the one of an earlier setup, so that a setup that is run again takes nothing away.

        Raises:
            OSError: The folder is not this box's own, or could not be written.
        """
        try:
            folder = self._manager.folder(PAIR_FOLDER, f"{PAIRED_ACCOUNT}:(OI)(CI)RX")
        except OSError as error:
            raise OSError(f"{error} {NEEDS_NODE}") from error
        path = folder / OFFER_NAME
        if peer is None:
            peer = self._peer_of(path.read_text("utf-8")) if path.is_file() else ""
        staging = path.with_suffix(".tmp")
        staging.write_text(json.dumps({"key": key, "peer": peer}), encoding="utf-8")
        staging.replace(path)

    @staticmethod
    def _peer_of(offer: str) -> str:
        try:
            peer = json.loads(offer)["peer"]
        except (ValueError, KeyError, TypeError):
            return ""
        return peer if isinstance(peer, str) else ""
