"""HTTP listeners with a numeric bound server name."""

from http.server import HTTPServer, ThreadingHTTPServer
from socketserver import TCPServer


def bind_numeric_http_server(server: HTTPServer) -> None:
    """Bind an HTTP listener and publish its numeric address and actual port."""
    TCPServer.server_bind(server)
    host, port = server.server_address[:2]
    server.server_name = str(host)
    server.server_port = int(port)


class NumericHTTPServer(ThreadingHTTPServer):
    """Report the bound address without consulting reverse DNS during startup."""

    def server_bind(self) -> None:
        """Bind the socket and publish its numeric address and actual port."""
        bind_numeric_http_server(self)
