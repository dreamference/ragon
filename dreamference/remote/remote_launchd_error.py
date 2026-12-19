"""The agent cannot be written or loaded safely."""

from dreamference.remote.remote_public_route_error import PublicRouteError


class LaunchdError(PublicRouteError):
    """The agent cannot be written or loaded safely."""


__all__ = ["LaunchdError"]
