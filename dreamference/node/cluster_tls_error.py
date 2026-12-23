"""The error of the mutual TLS link between a primary and its nodes."""


class ClusterTlsError(Exception):
    """The link has no usable certificate or trust. Never a reason to go on without TLS."""
