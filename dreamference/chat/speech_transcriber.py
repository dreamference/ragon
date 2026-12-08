"""The interface of a speech model (NODE_SIDECARS SC8)."""

from typing import Protocol


class Transcriber(Protocol):
    """Turns recorded audio into text."""

    def transcribe(self, audio: bytes, media: str) -> str:
        """Transcribes one recording.

        Args:
            audio (bytes): The recording as sent.
            media (str): Its media type.

        Returns:
            str: The text.
        """
        ...
