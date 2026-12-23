"""The error the SigLIP embedder raises for a request it refuses (NODE_SIDECARS SC7)."""


class EmbedderError(ValueError):
    """A request the embedder refuses; the message goes back in a 400."""
