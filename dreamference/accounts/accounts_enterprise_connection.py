"""An HTTPS connection to the address that was checked (spec §2's destination rule)."""

import http.client
import socket
import ssl


class EnterpriseConnection(http.client.HTTPSConnection):
    """Connects to the address that was checked, verifying the certificate for the host name."""

    def __init__(
        self, host: str, port: int, address: str, context: ssl.SSLContext, timeout: float
    ) -> None:
        """The name is verified; `address` is where the socket goes."""
        super().__init__(host, port, context=context, timeout=timeout)
        self.address = address
        self.tls = context

    def connect(self) -> None:
        """Connects to the checked address, with TLS for the host name."""
        raw = socket.create_connection((self.address, self.port), self.timeout)
        self.sock = self.tls.wrap_socket(raw, server_hostname=self.host)
