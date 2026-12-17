"""The one refusal of enterprise sign-in (specs/DREAMFERENCE_ENTERPRISE_AUTH.md §3)."""


class EnterpriseError(Exception):
    """A refusal with a fixed, loggable reason code.

    `code` is one of a small set of words that may go into the accounts journal; the message may
    be shown to the person. Neither ever carries a secret, a token, a code or a provider payload.
    """

    def __init__(self, code: str, message: str) -> None:
        """Keeps the reason code beside the message."""
        super().__init__(message)
        self.code = code
