"""Redirect handling for Admin public release discovery."""

from urllib.request import HTTPRedirectHandler


class NoReleaseRedirect(HTTPRedirectHandler):
    """Expose the release page response without following its Location."""

    def redirect_request(self, *_args: object, **_kwargs: object) -> None:
        """Leave the redirect response for the caller to validate."""
        return None
