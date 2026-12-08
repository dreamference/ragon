"""A name the node will not ask a certificate for."""

from dreamference.remote.remote_public_route_error import PublicRouteError


class DomainRefusedError(PublicRouteError):
    """A name the node will not ask a certificate for."""


__all__ = ["DomainRefusedError"]
