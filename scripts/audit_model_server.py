#!/usr/bin/env python3
"""A stand-in model server for the launches of the packaged desktop app in CI.

`ragon app-server` answers the app only once its model server does, and it waits up to 600 s for
one. The smoke launches' short audit session (`RAGON_APP_AUDIT`) therefore needs a server that
answers `/v1/models` and `/health`. No model runs here and nothing is generated.

    python3 audit_model_server.py <port-file>

It listens on a free port of 127.0.0.1, writes that port to <port-file>, and serves until killed
(at most ten minutes, so a step that could not stop it leaves nothing running).
"""

import json
import socketserver
import sys
import threading
from http.server import BaseHTTPRequestHandler, ThreadingHTTPServer
from pathlib import Path

LIFETIME_S = 600
MODELS = {
    "object": "list",
    "data": [
        {"id": "audit-stand-in", "object": "model", "owned_by": "vllm", "max_model_len": 131072}
    ],
}


class Handler(BaseHTTPRequestHandler):
    """Answers the two requests the launcher makes while it waits for its model server."""

    def do_GET(self):
        """`/v1/models` and `/health`; anything else is not found."""
        bodies = {"/v1/models": json.dumps(MODELS).encode(), "/health": b""}
        body = bodies.get(self.path.split("?")[0])
        self.send_response(404 if body is None else 200)
        self.send_header("Content-Type", "application/json")
        self.send_header("Content-Length", str(len(body or b"")))
        self.end_headers()
        self.wfile.write(body or b"")

    def log_message(self, *args):
        """Quiet: the step's log is the app's."""


class Server(ThreadingHTTPServer):
    """Binds without the reverse name lookup of `HTTPServer.server_bind`.

    That lookup can block for longer than a launch step waits for the port file.
    """

    def server_bind(self):
        """Bind only; the name and port come from the bound address."""
        socketserver.TCPServer.server_bind(self)
        self.server_name, self.server_port = self.server_address[:2]


def main(port_file):
    """Listen, write the port, serve until killed."""
    server = Server(("127.0.0.1", 0), Handler)
    # Renamed into place, so a reader never sees half a number.
    part = Path(port_file + ".part")
    part.write_text(str(server.server_address[1]), encoding="ascii")
    part.replace(port_file)
    timer = threading.Timer(LIFETIME_S, server.shutdown)
    timer.daemon = True
    timer.start()
    server.serve_forever()


if __name__ == "__main__":
    main(sys.argv[1])
