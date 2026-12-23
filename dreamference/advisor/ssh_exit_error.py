"""The other box answered over ssh with an exit code that is not 0."""


class SshExitError(RuntimeError):
    """Carries the code: 2 is a node's refusal of a request it does not know, 255 ssh's own failure."""

    def __init__(self, code: int) -> None:
        """Args: code: ssh's exit status."""
        super().__init__(f"SSH exited with status {code}")
        self.code = code
