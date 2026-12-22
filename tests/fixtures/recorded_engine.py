"""A back end that plays recorded chat answers to the gate, for the tests of the Claude routes.

It answers `GET /v1/models` with one model and `POST /v1/chat/completions` with the next queued
answer, else a plain one, in the shapes ragon-serve and SGLang send. Every request it got is kept
in `seen` as (path, headers, body).
"""

import json
import threading
from http.server import BaseHTTPRequestHandler, ThreadingHTTPServer

MODEL = "served-model"
WINDOW = 4096
REPLY = "pong"


def completion(message=None, finish="stop", usage=None, **choice):
    """A chat completion as ragon-serve writes one."""
    return {
        "id": "chatcmpl-1",
        "object": "chat.completion",
        "created": 1,
        "model": MODEL,
        "choices": [
            {
                "index": 0,
                "message": {"role": "assistant", "content": REPLY, **(message or {})},
                "finish_reason": finish,
                **choice,
            }
        ],
        "usage": {
            "prompt_tokens": 12,
            "completion_tokens": 3,
            "total_tokens": 15,
            "prompt_tokens_details": {"cached_tokens": 8},
            "completion_tokens_details": {"reasoning_tokens": 1},
            **(usage or {}),
        },
    }


class RecordedEngineHandler(BaseHTTPRequestHandler):
    """One request of the recorded engine."""

    protocol_version = "HTTP/1.1"

    def log_message(self, message_format, *args):
        return

    def reply(self, status, body):
        data = json.dumps(body).encode()
        self.send_response(status)
        self.send_header("Content-Type", "application/json")
        self.send_header("Content-Length", str(len(data)))
        self.end_headers()
        self.wfile.write(data)

    def do_GET(self):
        self.server.seen.append((self.path, dict(self.headers), None))
        if self.path.split("?")[0] == "/v1/models":
            entry = {"id": MODEL, "object": "model", "created": 1767225600, "max_model_len": WINDOW}
            self.reply(200, {"object": "list", "data": [entry]})
        else:
            self.reply(404, {"error": {"message": "no route"}})

    def do_POST(self):
        body = json.loads(self.rfile.read(int(self.headers.get("Content-Length", 0))) or b"null")
        self.server.seen.append((self.path, dict(self.headers), body))
        if self.path != "/v1/chat/completions":
            self.reply(404, {"error": {"message": "no route"}})
            return
        status, answer = self.server.queued.pop(0) if self.server.queued else (200, completion())
        if status == 0:  # An engine still at work: it answers only once the client is gone.
            self.server.left.set() if self.connection.recv(1) == b"" else None
            self.close_connection = True
            return
        self.reply(status, answer)


class RecordedEngine:
    """The recorded engine on a loopback port, run in a thread."""

    def __init__(self):
        self.server = ThreadingHTTPServer(("127.0.0.1", 0), RecordedEngineHandler)
        self.server.daemon_threads = True
        self.server.seen = []
        self.server.queued = []
        self.server.left = threading.Event()
        self.thread = threading.Thread(target=self.server.serve_forever, daemon=True)

    @property
    def port(self):
        return self.server.server_address[1]

    @property
    def left(self):
        return self.server.left

    @property
    def generated(self):
        """The bodies of the generation requests, oldest first."""
        return [body for path, _, body in self.server.seen if path == "/v1/chat/completions"]

    @property
    def seen(self):
        return self.server.seen

    def queue(self, body, status=200):
        self.server.queued.append((status, body))

    def start(self):
        self.thread.start()
        return self

    def stop(self):
        self.server.shutdown()
        self.server.server_close()
