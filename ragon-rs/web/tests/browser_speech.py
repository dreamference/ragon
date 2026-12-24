"""Serve the native speech HTTP handler with a deterministic inference backend."""

import sys
from typing import Final

from dreamference.chat.speech_native import SpeechUnavailable, make_server

TRANSCRIPT: Final[str] = "The blue kite is ready to fly."
WEBM_MEDIA_TYPE: Final[str] = "audio/webm"
EBML_HEADER: Final[bytes] = b"\x1a\x45\xdf\xa3"
OPUS_HEADER: Final[bytes] = b"OpusHead"
MIN_RECORDING_BYTES: Final[int] = 1024


class FixtureTranscriber:
    """Recognize the fixture once a nonempty WebM/Opus recording reaches inference."""

    def transcribe(self, audio: bytes, media: str, prompt: str | None = None) -> str:
        """Check the recorder output and return the phrase spoken by the WAV fixture.

        Args:
            audio: Audio extracted by the production multipart parser.
            media: Media type of the audio part.
            prompt: Optional vocabulary hint from the client.

        Returns:
            The synthetic fixture's transcript.

        Raises:
            SpeechUnavailable: The upload does not look like a Chromium recording.
        """
        if (
            media != WEBM_MEDIA_TYPE
            or not audio.startswith(EBML_HEADER)
            or OPUS_HEADER not in audio
            or len(audio) < MIN_RECORDING_BYTES
        ):
            raise SpeechUnavailable("expected a Chromium WebM/Opus recording")
        return TRANSCRIPT


if __name__ == "__main__":
    with make_server(FixtureTranscriber(), port=0) as server:
        sys.stdout.write(f"{server.server_port}\n")
        sys.stdout.flush()
        server.serve_forever()
