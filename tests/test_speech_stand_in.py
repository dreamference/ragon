"""Tests for the stand-in speech transcriber (NODE_SIDECARS SC8)."""

from dreamference.chat.speech_stand_in import StandInTranscriber


def test_fixed_text_is_returned_even_when_empty() -> None:
    assert StandInTranscriber("hello").transcribe(b"abc", "audio/wav") == "hello"
    assert StandInTranscriber("").transcribe(b"abc", "audio/wav") == ""


def test_without_text_the_recording_is_described() -> None:
    assert StandInTranscriber().transcribe(b"abcd", "audio/ogg") == "stand-in audio/ogg 4"
