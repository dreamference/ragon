"""The error a packed SearXNG runtime check raises (SIDECARS SC6, M4)."""


class LayoutError(Exception):
    """The packed runtime is missing, is not the bundle's own, or has no SearXNG."""
