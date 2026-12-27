"""Raised when Windows has no `bash` that can run a script."""


class BashNotFoundError(RuntimeError):
    """No `bash` was found but, at most, the WSL launcher."""
