"""`NodeNotAdvertisedError`: a node that this machine's network does not announce."""


class NodeNotAdvertisedError(Exception):
    """No advert of the node was found and no other address of it is known, so SSH was not tried."""
