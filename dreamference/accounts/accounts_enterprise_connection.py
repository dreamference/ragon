"""An HTTPS connection to the addresses that were checked (spec §2's destination rule)."""

import http.client
import socket
import ssl


class EnterpriseConnection(http.client.HTTPSConnection):
    """Connects to the address that was checked, verifying the certificate for the host name."""

    def __init__(
        self, host: str, port: int, addresses: list[str], context: ssl.SSLContext, timeout: float
    ) -> None:
        """The name is verified; `addresses` are the only places the socket goes."""
        super().__init__(host, port, context=context, timeout=timeout)
        self.addresses = addresses
        self.tls = context

    def connect(self) -> None:
        """Connects to the first checked address that answers, with TLS for the host name."""
        failed: OSError | None = None
        for address in self.addresses:
            try:
                raw = socket.create_connection((address, self.port), self.timeout)
                break
            except OSError as error:
                failed = error
        else:
            raise failed or OSError("no address")
        self.sock = self.tls.wrap_socket(raw, server_hostname=self.host)
