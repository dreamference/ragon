"""PortTakenError (one class per file)."""

import errno


class PortTakenError(OSError):
    """Another program holds the port; the message names it and says what to do."""

    def __init__(self, port: int) -> None:
        """Names the port; 0 is any free one, so then none is left."""
        self.port = port
        advice = (
            f"port {port} is already in use. Stop the program that holds it "
            f"(`lsof -i :{port}` shows it), then start again."
            if port
            else "no free port is left, every one is in use. "
            "Stop a program that holds one, then start again."
        )
        super().__init__(errno.EADDRINUSE, advice)

    def __str__(self) -> str:
        """The sentence alone, without the error number."""
        return str(self.strerror)
