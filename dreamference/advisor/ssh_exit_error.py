"""The other box answered over ssh with an exit code that is not 0."""


class SshExitError(RuntimeError):
    """Carries what `NodeRefusal` reads; the code 255 is ssh's own failure."""

    def __init__(self, code: int, stderr: str = "") -> None:
        """Args: code: ssh's exit status. stderr: what came on standard error."""
        super().__init__(f"SSH exited with status {code}")
        self.code = code
        self.stderr = stderr
