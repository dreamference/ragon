"""The authority's HTTPS interface; the tests give it a stand-in (PUBLIC_WEB row PW3)."""

from typing import Protocol

from dreamference.remote.remote_public_acme_response import AcmeResponse


class AcmeTransport(Protocol):
    """The authority's HTTPS interface; replaced by a stand-in in tests."""

    def request(
        self, method: str, url: str, body: bytes | None, headers: dict[str, str]
    ) -> AcmeResponse:
        """One request; never follows a redirect."""
        ...


__all__ = ["AcmeTransport"]
