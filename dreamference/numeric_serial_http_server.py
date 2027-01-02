"""A single-threaded HTTP listener with a numeric bound server name."""

from http.server import HTTPServer

from dreamference.numeric_http_server import bind_numeric_http_server


class NumericSerialHTTPServer(HTTPServer):
    """Report the bound address without consulting reverse DNS during startup."""

    def server_bind(self) -> None:
        """Bind the socket and publish its numeric address and actual port."""
        bind_numeric_http_server(self)
