"""The error that ends a command whose download the air gap forbids."""


class AirgapRefusalError(RuntimeError):
    """A download the air gap forbids; its message is the one sentence the owner reads."""
