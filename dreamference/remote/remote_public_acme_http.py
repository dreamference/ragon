"""The real transport: https only, no redirects, bounded body and time (PUBLIC_WEB row PW3)."""

import http.client
import urllib.error
import urllib.request
from typing import Any, Final

from dreamference.remote.remote_public_acme_error import AcmeError
from dreamference.remote.remote_public_acme_no_redirect import _NoRedirect
from dreamference.remote.remote_public_acme_response import AcmeResponse

MAX_BODY: Final[int] = 1_000_000
HTTP_TIMEOUT_S: Final[float] = 30.0
USER_AGENT: Final[str] = "ragon-node-acme/1"


class UrllibTransport:
    """HTTPS only, no redirects, bounded body and time."""

    def request(
        self, method: str, url: str, body: bytes | None, headers: dict[str, str]
    ) -> AcmeResponse:
        """One request to an https URL."""
        if not url.startswith("https://"):
            raise AcmeError("the authority is reached over https only")
        request = urllib.request.Request(
            url, data=body, method=method, headers={"User-Agent": USER_AGENT, **headers}
        )
        opener = urllib.request.build_opener(_NoRedirect)
        try:
            with opener.open(request, timeout=HTTP_TIMEOUT_S) as reply:
                return AcmeResponse(reply.status, _lower(reply.headers), reply.read(MAX_BODY + 1))
        except urllib.error.HTTPError as error:
            return AcmeResponse(error.code, _lower(error.headers), error.read(MAX_BODY + 1))
        except (urllib.error.URLError, OSError, http.client.HTTPException) as error:
            raise AcmeError(f"the authority could not be reached: {error}") from error


def _lower(headers: Any) -> dict[str, str]:  # noqa: ANN401
    return {key.lower(): value for key, value in headers.items()}


__all__ = ["HTTP_TIMEOUT_S", "MAX_BODY", "USER_AGENT", "UrllibTransport"]
