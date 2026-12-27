"""The stage program failed to answer."""

from typing import Final

LOW_MEMORY: Final = "low_memory"  # a reason code: the stage program found too little memory


class GenerationError(RuntimeError):
    """The stage program failed to answer."""

    def __init__(self, message: str, *, reason: str | None = None) -> None:
        """Attach an optional reason code to the stage diagnostic."""
        super().__init__(message)
        self.reason = reason

    def body(self) -> dict[str, str]:
        """Keep the original diagnostic and identify failures the caller can explain."""
        body = {"error": str(self)}
        if self.reason is not None:
            body["reason"] = self.reason
        return body
