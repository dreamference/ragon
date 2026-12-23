"""A stand-in speech model for tests and conformance runs (NODE_SIDECARS SC8)."""


class StandInTranscriber:
    """Answers a fixed sentence, or the recording's size; for tests and conformance runs."""

    def __init__(self, text: str | None = None) -> None:
        """Fixes the answer; None describes each recording instead."""
        self.text = text

    def transcribe(self, audio: bytes, media: str, prompt: str | None = None) -> str:
        """Returns the fixed text, or a description of the recording when none was set.

        Args:
            audio (bytes): The recording.
            media (str): Its media type.
            prompt (str | None): The user's word list; unused.

        Returns:
            str: The text.
        """
        return self.text if self.text is not None else f"stand-in {media} {len(audio)}"
