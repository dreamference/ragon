"""A back end that plays recorded chat answers to the gate, for the tests of the Claude routes.

It answers `GET /v1/models` with one model, `POST /tokenize` with a count of the words, and
`POST /v1/chat/completions` with the next queued answer, else a plain one, in the shapes ragon-serve
and SGLang send. Every request it got is kept in `seen` as (path, headers, body).
"""

import base64
import json
import threading
from http.server import BaseHTTPRequestHandler, ThreadingHTTPServer

MODEL = "served-model"
WINDOW = 4096
REPLY = "pong"
# The first bytes of the pictures ragon-serve reads, and its answer to a GIF, word for word.
READ_PICTURES = (b"\x89PNG\r\n\x1a\n", b"\xff\xd8\xff", b"RIFF")
GIF_REFUSED = "GIF images are not accepted (PNG, JPEG and WebP are)"


def with_accounts(folder, port):
    """The gate's file as it runs on its own, with the accounts service at another port."""
    return (
        f"import functools, sys; sys.path.insert(0, {str(folder)!r}); "
        "import model_gate_service as gate; gate.gate_auth.LOOKUP_TIMEOUT_S = 30.0; "
        "gate.UPSTREAM_CONNECT_TIMEOUT_S = 30.0; gate.ModelGateService = "
        f"functools.partial(gate.ModelGateService, accounts=('127.0.0.1', {port})); "
        "sys.exit(gate.main(sys.argv[1:]))"
    )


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
            entry["owned_by"] = self.server.owner
            self.reply(200, {"object": "list", "data": [entry]})
        elif self.path == "/model_info" and self.server.vision is not None:
            info = {"model_path": MODEL, "has_image_understanding": self.server.vision}
            self.reply(self.server.info_status, info)
        else:
            self.reply(404, {"error": {"message": "no route"}})

    def do_POST(self):
        body = json.loads(self.rfile.read(int(self.headers.get("Content-Length", 0))) or b"null")
        self.server.seen.append((self.path, dict(self.headers), body))
        if self.path == "/v1/responses" and (
            self.server.responses is not None or self.server.play_responses is not None
        ):
            self.answer_response(body)
            return
        if self.server.reads_pictures and not self.pictures_are_read(body):
            error = {"message": GIF_REFUSED, "type": "invalid_request_error"}
            self.reply(400, {"error": {**error, "code": "unsupported_image_format"}})
            return
        if self.path == "/tokenize":
            if self.server.tokenize != 200:
                self.reply(self.server.tokenize, {"error": {"message": "no route"}})
            elif isinstance(body, dict) and body.get("messages"):
                count = len(json.dumps(body["messages"]).split())
                self.reply(200, {"tokens": [1] * count, "count": count, "max_model_len": WINDOW})
            else:
                self.reply(400, {"error": {"message": "messages or prompt is required"}})
            return
        if self.path != "/v1/chat/completions":
            self.reply(404, {"error": {"message": "no route"}})
            return
        if self.server.chat is not None:
            status, answer = 200, self.server.chat(body)
        else:
            status, answer = (
                self.server.queued.pop(0) if self.server.queued else (200, completion())
            )
        if status == 0:  # An engine still at work: it answers only once the client is gone.
            self.server.left.set() if self.connection.recv(1) == b"" else None
            self.close_connection = True
            return
        if status == 200 and isinstance(body, dict) and body.get("stream"):
            self.stream(answer if isinstance(answer, list) else chunks({"content": REPLY}))
            return
        self.reply(status, answer)

    @staticmethod
    def pictures_are_read(body):
        """Whether each picture's first bytes, whatever it is called, are a kind the engine reads."""
        if not isinstance(body, dict):
            return True
        for key, image_type in (("messages", "image_url"), ("input", "input_image")):
            for url in RecordedEngineHandler.picture_urls(body.get(key), image_type):
                if not isinstance(url, str) or not url.startswith("data:image/"):
                    continue
                _, separator, data = url.partition(";base64,")
                if separator and not base64.b64decode(data).startswith(READ_PICTURES):
                    return False
        return True

    @staticmethod
    def picture_urls(turns, image_type):
        if not isinstance(turns, list):
            return
        for turn in turns:
            parts = turn.get("content") if isinstance(turn, dict) else None
            if not isinstance(parts, list):
                continue
            for part in parts:
                if not isinstance(part, dict) or part.get("type") != image_type:
                    continue
                url = part.get("image_url")
                yield url.get("url") if image_type == "image_url" and isinstance(url, dict) else url

    def answer_response(self, body):
        """A Responses answer: `server.responses(body)` gives its output items."""
        if self.server.play_responses is not None:
            self.stream(self.server.play_responses)
            return
        items = self.server.responses(body)
        answer = {
            "id": "resp_1",
            "object": "response",
            "created_at": 1,
            "status": "completed",
            "model": MODEL,
            "output": items,
            "parallel_tool_calls": True,
            "tool_choice": "auto",
            "tools": [],
            "usage": {
                "input_tokens": 12,
                "input_tokens_details": {"cached_tokens": 8},
                "output_tokens": 3,
                "output_tokens_details": {"reasoning_tokens": 0},
                "total_tokens": 15,
            },
        }
        if not body.get("stream"):
            self.reply(200, answer)
            return
        events = [{"type": "response.created", "response": {**answer, "output": []}}]
        for index, item in enumerate(items):
            at = {"output_index": index, "item_id": item["id"], "content_index": 0}
            events.append({"type": "response.output_item.added", **at, "item": item})
            for part in item.get("content") or []:
                events.append({"type": "response.output_text.delta", **at, "delta": part["text"]})
            events.append({"type": "response.output_item.done", **at, "item": item})
        events.append({"type": "response.completed", "response": answer})
        self.stream(
            f"event: {event['type']}\ndata: {json.dumps({**event, 'sequence_number': number})}\n\n".encode()
            for number, event in enumerate(events)
        )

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
        self.server.info_status = 200  # of /model_info, whose body stays the same
        self.server.reads_pictures = False  # True: it refuses a GIF, as the real one does
        self.server.owner = "ragon-engine"
        self.server.tokenize = 200  # 404: a build of the engine without the route
        self.server.responses = None  # (body) -> output items, for a test of /v1/responses
        self.server.play_responses = None  # the parts of a streamed /v1/responses answer, as is
        self.server.chat = None  # (body) -> chunks, in place of the queue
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
    def counted(self):
        """The bodies of the token count requests, oldest first; the gate's empty ones left out."""
        return [body for path, _, body in self.server.seen if path == "/tokenize" and body]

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
