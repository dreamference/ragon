"""The handler base of a sidecar: the base class's own refusals also drop the request."""

from http.server import BaseHTTPRequestHandler

from dreamference.chat.sidecar_http_server import SidecarHTTPServer, discard_unread


class SidecarRequestHandler(BaseHTTPRequestHandler):
    """Answer one request a connection, and drop what a refused one still sends."""

    def handle(self) -> None:
        """Answer one request: the server admits a connection for one, and counts no second one."""
        self.close_connection = True
        self.handle_one_request()

    def send_error(self, code: int, message: str | None = None, explain: str | None = None) -> None:
        """Answer (an unsupported method, a bad request line), then drop what is unread."""
        if isinstance(self.server, SidecarHTTPServer):
            self.server.answering()
        super().send_error(code, message, explain)
        discard_unread(self.connection, self.rfile)
