"""Raised when support bundle collection, node verification, or fail-closed redaction fails."""


class SupportBundleError(RuntimeError):
    """Raised when a support bundle cannot be collected or verified clean."""
