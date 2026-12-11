"""The error a speech transcriber raises when the model cannot run here (NODE_SIDECARS SC8)."""


class SpeechUnavailable(RuntimeError):  # noqa: N818 - the name is the public API
    """The speech model cannot run here; the message says why."""
