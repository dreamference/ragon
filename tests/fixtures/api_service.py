"""A stand-in for one of a node's own services: it keeps what it was asked and plays one answer."""

import json
import threading
from http.server import BaseHTTPRequestHandler, ThreadingHTTPServer

SPEECH = b"ID3" + bytes(range(256)) * 8
EMBEDDED = {
    "object": "list",
    "data": [{"object": "embedding", "index": 0, "embedding": [0.5, -0.25]}],
    "model": "stand-in-embedder",
    "usage": {"prompt_tokens": 3, "total_tokens": 3},
}
HEARD = {"text": "hello there"}


class ApiService:
    """A service on a free loopback port."""

    def __init__(self):
        self.seen = []  # (path, headers, body)
        self.answer = (200, "application/json", b"{}")
        self.chunks = None  # an answer of unknown length, sent piece by piece
        self.breaks = False  # whether it breaks off instead of ending such an answer
        self.held = None  # an event to wait for before an answer
        self.left = threading.Event()  # its caller hung up during such an answer
        service = self

        class Handler(BaseHTTPRequestHandler):
            protocol_version = "HTTP/1.1"

            def do_POST(self):
                service.serve(self)

            def log_message(self, *_):
                pass

        self.server = ThreadingHTTPServer(("127.0.0.1", 0), Handler)
        self.server.daemon_threads = True
        self.port = self.server.server_address[1]
        threading.Thread(target=self.server.serve_forever, args=(0.01,), daemon=True).start()

    def says(self, value, status=200, kind="application/json"):
        body = value if isinstance(value, bytes) else json.dumps(value).encode()
        self.answer, self.chunks = (status, kind, body), None
        return self

    def streams(self, pieces, kind, breaks=False):
        self.answer, self.chunks, self.breaks = (200, kind, b""), pieces, breaks
        return self

    def serve(self, handler):
        length = int(handler.headers.get("Content-Length") or 0)
        self.seen.append((handler.path, handler.headers, handler.rfile.read(length)))
        status, kind, body = self.answer
        if self.held is not None:
            handler.connection.settimeout(20)
            try:
                gone = handler.connection.recv(1) == b""
            except OSError:
                gone = False
            if gone:
                self.left.set()
                handler.close_connection = True
                return
        handler.send_response(status)
        handler.send_header("Content-Type", kind)
        handler.send_header("Server", "stand-in")
        if self.chunks is None:
            handler.send_header("Content-Length", str(len(body)))
            handler.end_headers()
            handler.wfile.write(body)
            return
        handler.send_header("Transfer-Encoding", "chunked")
        handler.end_headers()
        for piece in self.chunks:
            handler.wfile.write(b"%x\r\n%s\r\n" % (len(piece), piece))
            handler.wfile.flush()
        if not self.breaks:
            handler.wfile.write(b"0\r\n\r\n")
        handler.close_connection = True

    def stop(self):
        self.server.shutdown()
        self.server.server_close()


def staged(state, ports, model="served/speech-to-text", claude_api=True):
    """Writes `node.json` as the node does, with these services."""
    services = {name: {"port": port} for name, port in ports.items()}
    if "transcriptions" in services:
        services["transcriptions"]["model"] = model
    (state / "node.json").write_text(
        json.dumps({"claude_api": claude_api, "api_services": services}), encoding="utf-8"
    )
