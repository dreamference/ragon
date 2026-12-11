"""The refusal of the public route's generator and PROXY reader (PUBLIC_WEB row PW1)."""


class PublicRouteError(ValueError):
    """An input that would make the box's route unsafe, or a PROXY header the node must refuse."""


__all__ = ["PublicRouteError"]
