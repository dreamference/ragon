"""The numeric loopback HTTP listener for Web Canvas."""

import http.server
import socketserver


class CanvasHTTPServer(http.server.ThreadingHTTPServer):
    """Serve the numeric loopback address without consulting reverse DNS."""

    def server_bind(self) -> None:
        """Bind the socket and use its numeric address as the server name."""
        socketserver.TCPServer.server_bind(self)
        self.server_name, self.server_port = self.server_address[:2]
