"""A redirect handler that follows nothing: a redirected authority is an error (PUBLIC_WEB row PW3)."""

import urllib.request
from typing import Any


class _NoRedirect(urllib.request.HTTPRedirectHandler):
    def redirect_request(self, *_args: Any, **_kwargs: Any) -> None:  # noqa: ANN401
        return None


__all__ = ["_NoRedirect"]
