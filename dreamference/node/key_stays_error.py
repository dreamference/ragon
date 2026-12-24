"""`KeyStaysError`: a key that is not, or no longer, a former primary's to remove."""


class KeyStaysError(Exception):
    """This node follows another primary than the one that asks, or the key is no former one's."""
