"""faster-whisper on the CPU as the speech model of a macOS node (NODE_SIDECARS SC8)."""

import tempfile
from typing import Any, Final

from dreamference.chat.speech_unavailable import SpeechUnavailable

MODEL: Final[str] = "Systran/faster-whisper-small"


class FasterWhisper:
    """faster-whisper on the CPU (int8), loaded on first use so the server starts at once."""

    def __init__(self, model: str = MODEL, model_dir: str | None = None) -> None:
        """Remembers the model name and where it is kept; nothing is loaded yet."""
        self.model_name = model
        self.model_dir = model_dir
        self._model: Any | None = None

    def transcribe(self, audio: bytes, media: str) -> str:
        """Transcribes on the CPU.

        Args:
            audio (bytes): The recording.
            media (str): Its media type (the decoder sniffs the container, so it is unused).

        Returns:
            str: The text.

        Raises:
            SpeechUnavailable: faster-whisper is not in the runtime, or the model is absent.
        """
        if self._model is None:
            try:
                from faster_whisper import WhisperModel  # type: ignore[import-not-found]
            except ImportError as exc:
                raise SpeechUnavailable(
                    "faster-whisper is not installed in the node runtime"
                ) from exc
            try:
                self._model = WhisperModel(
                    self.model_name, device="cpu", compute_type="int8", download_root=self.model_dir
                )
            except Exception as exc:  # the library raises its own types for a missing model
                raise SpeechUnavailable(f"the speech model could not be loaded: {exc}") from exc
        with tempfile.NamedTemporaryFile(suffix=".audio") as handle:
            handle.write(audio)
            handle.flush()
            segments, _ = self._model.transcribe(handle.name)
            return " ".join(segment.text.strip() for segment in segments).strip()
