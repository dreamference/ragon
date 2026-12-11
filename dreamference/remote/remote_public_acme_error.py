"""The ACME exchange failed or an answer is not acceptable (PUBLIC_WEB row PW3)."""


class AcmeError(RuntimeError):
    """The exchange failed or the authority's answer is not acceptable; nothing was installed."""


__all__ = ["AcmeError"]
