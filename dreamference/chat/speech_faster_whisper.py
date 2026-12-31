"""faster-whisper on the CPU as the speech model of a macOS node (NODE_SIDECARS SC8)."""

import tempfile
import threading
from pathlib import Path
from typing import Any, Final

from dreamference.chat.speech_unavailable import SpeechUnavailable
from dreamference.chat.speech_undecodable import SpeechUndecodable

MAX_TRANSCRIPT_CHARS: Final[int] = 1024 * 1024
MAX_SEGMENTS: Final[int] = 8192
MODEL: Final[str] = "Systran/faster-whisper-small"


def local_model_path(model_dir: str | None, model: str = MODEL) -> Path:
    """Resolve complete local speech weights using the same rules as transcription."""
    if not model_dir or not Path(model_dir).is_absolute():
        raise SpeechUnavailable("local speech weights are unavailable")
    root = Path(model_dir).resolve()
    model_path = root
    # Older installations pass the per-node Hugging Face cache. Resolve its
    # snapshot offline; the inference library only ever sees a directory.
    if not (root / "model.bin").is_file():
        try:
            from huggingface_hub import try_to_load_from_cache  # type: ignore[import-not-found]

            cached = try_to_load_from_cache(model, "model.bin", cache_dir=str(root))
        except (ImportError, OSError, ValueError):
            cached = None
        if not isinstance(cached, str):
            raise SpeechUnavailable("local speech weights are unavailable")
        model_path = Path(cached).parent
    for name in ("model.bin", "config.json", "tokenizer.json"):
        asset = model_path / name
        if not asset.is_file() or not asset.resolve().is_relative_to(root):
            raise SpeechUnavailable("local speech weights or tokenizer are unavailable")
    return model_path


class FasterWhisper:
    """faster-whisper on the CPU (int8), loaded on first use so the server starts at once."""

    def __init__(self, model: str = MODEL, model_dir: str | None = None) -> None:
        """Remembers the model name and where it is kept; nothing is loaded yet."""
        self._init_lock = threading.Lock()
        self.model_name = model
        self.model_dir = model_dir
        self._model: Any | None = None

    def transcribe(self, audio: bytes, media: str, prompt: str | None = None) -> str:
        """Transcribes on the CPU.

        Args:
            audio (bytes): The recording.
            media (str): Its media type (the decoder sniffs the container, so it is unused).
            prompt (str | None): The user's word list, given to Whisper as its initial prompt.

        Returns:
            str: The text.

        Raises:
            SpeechUndecodable: The recording could not be decoded.
            SpeechUnavailable: faster-whisper is not in the runtime, or the model is absent.
        """
        with self._init_lock:
            if self._model is None:
                self._load_local()
            model = self._model
            assert model is not None
        with tempfile.NamedTemporaryFile(suffix=".audio") as handle:
            handle.write(audio)
            handle.flush()
            self._validate_recording(handle.name)
            segments, _ = model.transcribe(
                handle.name, **({"initial_prompt": prompt} if prompt else {})
            )
            parts = []
            remaining = MAX_TRANSCRIPT_CHARS
            for index, segment in enumerate(segments):
                remaining -= len(segment.text) + int(index > 0)
                if remaining < 0 or index >= MAX_SEGMENTS:
                    raise SpeechUnavailable("transcript exceeds the output limit")
                parts.append(segment.text.strip())
            return " ".join(parts).strip()

    @staticmethod
    def _validate_recording(path: str) -> None:
        from av import open as open_audio  # type: ignore[import-not-found]
        from av.error import EOFError as AudioEOFError  # type: ignore[import-not-found]
        from av.error import InvalidDataError  # type: ignore[import-not-found]

        try:
            with open_audio(path) as container:
                if not container.streams.audio or next(container.decode(audio=0), None) is None:
                    raise SpeechUndecodable
        except (InvalidDataError, AudioEOFError) as exc:
            raise SpeechUndecodable from exc

    def _load_local(self) -> None:
        try:
            from faster_whisper import WhisperModel  # type: ignore[import-not-found]
        except ImportError as exc:
            raise SpeechUnavailable("faster-whisper is not installed in the node runtime") from exc
        model_path = local_model_path(self.model_dir, self.model_name)
        try:
            self._model = WhisperModel(
                str(model_path), device="cpu", compute_type="int8", local_files_only=True
            )
        except Exception as exc:
            raise SpeechUnavailable("the local speech model could not be loaded") from exc
