"""The agent cannot be written or loaded safely."""


class LaunchdError(Exception):
    """The agent cannot be written or loaded safely; nothing was changed."""


__all__ = ["LaunchdError"]
