"""The public route as set up on one box (PUBLIC_WEB PW-11)."""

from dataclasses import dataclass


@dataclass(frozen=True)
class PublicRouteRecord:
    """The box's name, the public name, the SSH destination and whether the box keeps a connection log."""

    box: str
    public_name: str
    box_log: bool = True
    ssh: str | None = None


__all__ = ["PublicRouteRecord"]
