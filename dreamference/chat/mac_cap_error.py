"""The error a bad registry platform entry raises (SIDECARS M1, C3)."""


class CapError(ValueError):
    """The registry's platform entry carries a cap that cannot be trusted."""
