"""The only way enterprise sign-in reaches the identity provider.

One HTTPS request to one approved URL: the certificate and name are checked (with the provider's
own imported CA beside the system's, in a TLS context used for nothing else), no redirect is
followed, no proxy is read from the environment, the answer is bounded, and with air-gap mode on
a name that resolves to a public address is refused before any connection is made
(specs/DREAMFERENCE_ENTERPRISE_AUTH.md §2).
"""

import http.client
import ipaddress
import socket
import ssl
import time
import urllib.parse
from collections.abc import Callable
from typing import Final

from dreamference.accounts.accounts_enterprise_connection import EnterpriseConnection
from dreamference.accounts.accounts_enterprise_error import EnterpriseError

MAX_ANSWER: Final[int] = 256 * 1024
CALL_TIMEOUT_S: Final[float] = 5.0
# All provider calls of one request together, under the 20 s `ragon web` waits for an answer.
BUDGET_S: Final[float] = 12.0
DEFAULT_PORT: Final[int] = 443
SCHEME: Final[str] = "https"

# (method, url, headers, body, ca_pem, deadline) -> (status, body)
Transport = Callable[[str, str, dict[str, str], bytes | None, str, float], tuple[int, bytes]]


class EnterpriseHttp:
    """Makes the provider calls; the air-gap answer is injected."""

    def __init__(self, airgapped: Callable[[], bool] | None = None) -> None:
        """Keeps the air-gap probe (no probe means off)."""
        self.airgapped = airgapped or (lambda: False)

    @classmethod
    def tls_context(cls, ca_pem: str) -> ssl.SSLContext:
        """A verifying client context, with the provider's imported CA added when there is one."""
        context = ssl.create_default_context()
        if ca_pem:
            context.load_verify_locations(cadata=ca_pem)
        return context

    def resolve(self, host: str, port: int) -> list[str]:
        """The addresses to try, all refused when air-gap mode forbids any of them."""
        try:
            found = socket.getaddrinfo(host, port, type=socket.SOCK_STREAM)
        except OSError as error:
            raise EnterpriseError(
                "provider-unreachable", "The provider's name does not resolve."
            ) from error
        addresses = [str(entry[4][0]) for entry in found]
        if self.airgapped() and any(ipaddress.ip_address(a).is_global for a in addresses):
            raise EnterpriseError(
                "airgapped", "Air-gap mode is on and the provider resolves to a public address."
            )
        return addresses

    @classmethod
    def require_local_destination(cls, url: str) -> None:
        """Check an approved browser destination against the air-gap address policy."""
        parts = urllib.parse.urlsplit(url)
        if parts.scheme != SCHEME or not parts.hostname:
            raise EnterpriseError("bad-url", "Only HTTPS provider URLs are contacted.")
        if not cls(lambda: True).resolve(parts.hostname, parts.port or DEFAULT_PORT):
            raise EnterpriseError("provider-unreachable", "The provider's name does not resolve.")

    def __call__(
        self,
        method: str,
        url: str,
        headers: dict[str, str],
        body: bytes | None,
        ca_pem: str,
        deadline: float,
    ) -> tuple[int, bytes]:
        """Sends one request; raises `EnterpriseError` for anything but a bounded answer."""
        parts = urllib.parse.urlsplit(url)
        host = parts.hostname or ""
        if parts.scheme != SCHEME or not host:
            raise EnterpriseError("bad-url", "Only HTTPS provider URLs are contacted.")
        port = parts.port or DEFAULT_PORT
        remaining = min(CALL_TIMEOUT_S, deadline - time.monotonic())
        if remaining <= 0:
            raise EnterpriseError("provider-timeout", "The provider took too long.")
        connection = EnterpriseConnection(
            host, port, self.resolve(host, port), self.tls_context(ca_pem), remaining
        )
        try:
            connection.request(method, parts.path or "/", body=body, headers=headers)
            response = connection.getresponse()
            answer = response.read(MAX_ANSWER + 1)
        except (OSError, http.client.HTTPException) as error:
            code = "provider-tls" if isinstance(error, ssl.SSLError) else "provider-unreachable"
            raise EnterpriseError(code, "The provider could not be reached securely.") from error
        finally:
            connection.close()
        if len(answer) > MAX_ANSWER:
            raise EnterpriseError("provider-answer", "The provider's answer is too large.")
        return response.status, answer
