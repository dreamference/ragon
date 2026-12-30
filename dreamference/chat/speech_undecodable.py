"""A recording from which the native speech decoder could not read audio."""


class SpeechUndecodable(ValueError):  # noqa: N818 - follows SpeechUnavailable
    """The request supplied damaged audio or audio with no decodable samples."""
