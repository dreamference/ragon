"""A threaded HTTP listener with a numeric bound server name."""

from http.server import ThreadingHTTPServer
from socketserver import TCPServer


class NumericHTTPServer(ThreadingHTTPServer):
    """Report the bound address without consulting reverse DNS during startup."""

    def server_bind(self) -> None:
        """Bind the socket and publish its numeric address and actual port."""
        TCPServer.server_bind(self)
        host, port = self.server_address[:2]
        self.server_name = str(host)
        self.server_port = int(port)
