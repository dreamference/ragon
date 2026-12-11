"""The public route as set up on one box (PUBLIC_WEB row PW1, follow-up)."""

from dataclasses import dataclass


@dataclass(frozen=True)
class PublicRouteRecord:
    """The box's name, the public name and whether the box keeps a connection log."""

    box: str
    public_name: str
    box_log: bool


__all__ = ["PublicRouteRecord"]
