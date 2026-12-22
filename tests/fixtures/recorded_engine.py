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


def chunks(*deltas, finish="stop", usage=None, **choice):
    """A streamed chat completion as ragon-serve writes one: a chunk a delta, the end, the usage.

    A number among the deltas is a pause of that many seconds.
    """

    def chunk(choices, **more):
        head = {"id": "chatcmpl-1", "object": "chat.completion.chunk", "created": 1}
        return {**head, "model": MODEL, "choices": choices, **more}

    end = {"index": 0, "delta": {}, "finish_reason": finish, **choice}
    counts = completion(usage=usage)["usage"]
    return [
        *(
            chunk([{"index": 0, "delta": delta, "finish_reason": None}])
            if isinstance(delta, dict)
            else delta
            for delta in deltas
        ),
        chunk([end]),
        chunk([], usage=counts),
    ]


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
        elif self.path == "/model_info" and self.server.vision is not None:
            info = {"model_path": MODEL, "has_image_understanding": self.server.vision}
            self.reply(200, info)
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
        if status == 200 and body and body.get("stream"):
            self.stream(answer if isinstance(answer, list) else chunks({"content": REPLY}))
            return
        self.reply(status, answer)

    def stream(self, parts):
        """Plays a stream: a dict is an event, bytes go out as they are, a number is a pause.

        A list that ends with None breaks the connection there instead of ending the answer.
        """
        self.send_response(200)
        self.send_header("Content-Type", "text/event-stream")
        self.send_header("Transfer-Encoding", "chunked")
        self.end_headers()
        self.close_connection = True
        try:
            if all(self.play(part) for part in [*parts, b"data: [DONE]\n\n"]):
                self.wfile.write(b"0\r\n\r\n")
        except OSError:
            self.server.left.set()

    def play(self, part):
        """One part of a stream; False when the answer breaks off there."""
        if part is None:
            return False
        if isinstance(part, (int, float)):
            return not self.server.stopping.wait(part)
        data = part if isinstance(part, bytes) else b"data: %b\n\n" % json.dumps(part).encode()
        self.wfile.write(b"%x\r\n%b\r\n" % (len(data), data))
        return True


class RecordedEngine:
    """The recorded engine on a loopback port, run in a thread."""

    def __init__(self):
        self.server = ThreadingHTTPServer(("127.0.0.1", 0), RecordedEngineHandler)
        self.server.daemon_threads = True
        self.server.seen = []
        self.server.queued = []
        self.server.vision = (
            True  # False: a model without images; None: an engine that does not say
        )
        self.server.left = threading.Event()
        self.server.stopping = threading.Event()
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
        self.server.stopping.set()
        self.server.shutdown()
        self.server.server_close()
