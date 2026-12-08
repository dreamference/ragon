"""An input the Windows service generators refuse."""


class WindowsServiceError(ValueError):
    """An input the service generators refuse."""


__all__ = ["WindowsServiceError"]
