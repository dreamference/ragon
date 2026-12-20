"""The interface of a speech model (NODE_SIDECARS SC8)."""

from typing import Protocol


class Transcriber(Protocol):
    """Turns recorded audio into text."""

    def transcribe(self, audio: bytes, media: str, prompt: str | None = None) -> str:
        """Transcribes one recording.

        Args:
            audio (bytes): The recording as sent.
            media (str): Its media type.
            prompt (str | None): The user's word list (Whisper's initial prompt), when sent.

        Returns:
            str: The text.
        """
        ...
