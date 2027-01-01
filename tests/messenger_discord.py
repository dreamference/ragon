"""Discord on loopback for the messenger release tests: its REST API v10 and its Gateway.

The built ragon knows one address, `https://discord.com/api/v10`, and takes no other. So the bridge gets
this stand-in as its HTTPS proxy and its certificate authority as the trusted one (`bridge_env`), and
sends what it would send to Discord. Any other host is refused.
"""

import base64
import hashlib
import json
import re
import ssl
import struct
import time
from contextlib import suppress
from http.server import BaseHTTPRequestHandler, ThreadingHTTPServer
from queue import Empty, Queue
from threading import Condition, Thread

import pytest
from messenger_node import REFUSALS

from dreamference.vllm_server.model_gate_tls import ModelGateTls

APPLICATION = "300000000000000001"
BOT_DM = 1
TEXT_LIMIT = 2000
SAY_NOW = 4  # an interaction's answer that is a message
HEARTBEAT, IDENTIFY = 1, 2
# The REST calls whose answer is always the same: method and path, status, body.
TAKEN = (
    (r"GET /users/@me", 200, {"id": APPLICATION, "username": "box_test", "bot": True}),
    (r"GET /applications/@me", 200, {"id": APPLICATION, "bot_public": False}),
    (r"PUT /applications/\d+/commands", 200, []),
    (r"PATCH /channels/\d+/messages/\d+", 200, {}),
    (r"DELETE /channels/\d+/messages/\d+", 204, None),
    (r"POST /channels/\d+/typing", 204, None),
)


class DiscordApi(ThreadingHTTPServer):
    """One bot at Discord, and the people who write to it in direct messages."""

    TOKEN = "discord-fixture-token"
    PHONE = "200000000000000007"
    daemon_threads = True

    def __init__(self, folder):
        super().__init__(("127.0.0.1", 0), DiscordHandler)
        certificates = ModelGateTls.ensure(folder, ["discord.com"])
        self.authority = certificates / "ca.pem"
        self.tls = ssl.SSLContext(ssl.PROTOCOL_TLS_SERVER)
        self.tls.load_cert_chain(certificates / "server.pem", certificates / "server.key")
        self.changed = Condition()
        self.gateway = None  # the open connection of a bot that identified itself
        self.calls = []  # (method, path) of every REST call
        self.refused = []  # the calls Discord would not take, with the reason
        self.messages = Queue()  # what a person sees, for `wait_for`
        self.number = 0

    def __enter__(self):
        Thread(target=self.serve_forever, daemon=True).start()
        return self

    def __exit__(self, *_):
        self.shutdown()
        self.server_close()

    def bridge_env(self):
        """What makes the bridge, and only it, reach this server as discord.com."""
        return {
            "HTTPS_PROXY": f"http://127.0.0.1:{self.server_port}",
            "NO_PROXY": "localhost,127.0.0.1",
            "SSL_CERT_FILE": str(self.authority),
        }

    @staticmethod
    def channel(user):
        """The direct-message channel of `user` with the bot."""
        return "1" + user[1:]

    def send_event(self, name, data):
        """Sends one event over the Gateway, once a bot is connected."""
        with self.changed:
            assert self.changed.wait_for(lambda: self.gateway, 30), "no bot came to the Gateway"
            self.number += 1
            event = {"op": 0, "s": self.number, "t": name, "d": data}
            self.gateway.send_frame(json.dumps(event).encode())

    def say(self, text, *, user=PHONE):
        """The person `user` types `text` to the bot."""
        author = {"id": user, "username": "phone"}
        message = {"id": str(time.time_ns()), "type": 0, "channel_id": self.channel(user)}
        self.send_event(
            "MESSAGE_CREATE", {**message, "author": author, "content": text, "attachments": []}
        )

    def command(self, name, *, user=PHONE, **options):
        """The person `user` runs the slash command `name`, as Discord's own client sends it."""
        given = [{"name": key, "type": 3, "value": value} for key, value in options.items()]
        self.send_event(
            "INTERACTION_CREATE",
            {
                "id": str(time.time_ns()),
                "token": f"interaction.{user}",
                "type": 2,
                "context": BOT_DM,
                "user": {"id": user, "username": "phone"},
                "channel_id": self.channel(user),
                "data": {"name": name, "options": given},
            },
        )

    def wait_for(self, text, *, user=PHONE, seconds=30):
        """The next message to `user` that holds `text`; a sentence about a failure ends the wait."""
        deadline = time.monotonic() + seconds
        seen = []
        while True:
            try:
                channel, said = self.messages.get(timeout=max(0, deadline - time.monotonic()))
            except Empty:
                pytest.fail(f"no {text!r} on the phone in {seconds} s, it got: {seen!r}")
            seen.append(said)
            if channel == self.channel(user) and text in said:
                return said
            if any(refusal in said.lower() for refusal in REFUSALS):
                pytest.fail(f"waited for {text!r}, the phone got: {seen!r}")


class DiscordHandler(BaseHTTPRequestHandler):
    """One connection: the proxy's CONNECT and the REST calls in it, or the Gateway's WebSocket."""

    protocol_version = "HTTP/1.1"

    def log_message(self, message_format, *args):
        return

    def do_CONNECT(self):
        if self.path != "discord.com:443":
            self.reply(403, {"message": "only discord.com is here"})
            return
        self.send_response(200)
        self.end_headers()
        self.connection = self.server.tls.wrap_socket(self.connection, server_side=True)
        self.rfile = self.connection.makefile("rb")
        self.wfile = self.connection.makefile("wb", 0)
        self.close_connection = False

    def finish(self):
        super().finish()
        if isinstance(self.connection, ssl.SSLSocket):
            self.connection.close()

    def do_GET(self):
        if self.headers.get("Upgrade", "").lower() == "websocket":
            self.gateway()
        else:
            self.rest()

    def rest(self):
        body = json.loads(self.rfile.read(int(self.headers.get("Content-Length", 0))) or b"null")
        server, path = self.server, self.path.removeprefix("/api/v10")
        server.calls.append((self.command, path))
        if self.headers.get("Authorization") != f"Bot {server.TOKEN}":
            return self.refuse(401, "401: Unauthorized")
        call = f"{self.command} {path}"
        if shown := re.fullmatch(r"POST /channels/(\d+)/messages", call):
            return self.message(shown[1], body, 200)
        if (
            shown := re.fullmatch(r"POST /interactions/\d+/interaction\.(\d+)/callback", call)
        ) and (body["type"] == SAY_NOW):
            return self.message(server.channel(shown[1]), body["data"], 204)
        for taken, status, answer in TAKEN:
            if re.fullmatch(taken, call):
                return self.reply(status, answer)
        if call == "GET /gateway/bot":
            return self.reply(200, {"url": f"ws://127.0.0.1:{server.server_port}"})
        return self.refuse(404, "404: Not Found")

    do_POST = do_PUT = do_PATCH = do_DELETE = rest  # noqa: N815

    def message(self, channel, body, status):
        """Shows a message in `channel`, if Discord would."""
        text = body.get("content", "")
        if not text or len(text) > TEXT_LIMIT:
            return self.refuse(400, "Invalid Form Body: content")
        self.server.messages.put((channel, text))
        return self.reply(status, {"id": str(time.time_ns()), "channel_id": channel})

    def refuse(self, status, why):
        self.server.refused.append((self.command, self.path, why))
        return self.reply(status, {"code": 0, "message": why})

    def reply(self, status, body=None):
        data = b"" if status == 204 else json.dumps(body).encode()
        self.send_response(status)
        self.send_header("Content-Type", "application/json")
        self.send_header("Content-Length", str(len(data)))
        self.end_headers()
        self.wfile.write(data)

    def gateway(self):
        """The Gateway: hello, the bot's identify with its token, then events to it."""
        key = self.headers["Sec-WebSocket-Key"] + "258EAFA5-E914-47DA-95CA-C5AB0DC85B11"
        self.send_response(101)
        self.send_header("Upgrade", "websocket")
        self.send_header("Connection", "Upgrade")
        accept = base64.b64encode(hashlib.sha1(key.encode()).digest()).decode()
        self.send_header("Sec-WebSocket-Accept", accept)
        self.end_headers()
        self.close_connection = True
        server = self.server
        self.send_frame(b'{"op": 10, "d": {"heartbeat_interval": 5000}}')
        with suppress(ConnectionError, EOFError):
            while (frame := self.read_frame()) is not None:
                self.take(frame)
        with server.changed:
            if server.gateway is self:
                server.gateway = None

    def take(self, frame):
        """One frame of the bot: its identify, or a heartbeat."""
        server = self.server
        with server.changed:
            if frame["op"] == HEARTBEAT:
                self.send_frame(b'{"op": 11}')
            elif frame["op"] == IDENTIFY and frame["d"]["token"] == server.TOKEN:
                resume = f"ws://127.0.0.1:{server.server_port}"
                ready = {"session_id": "fixture", "resume_gateway_url": resume}
                ready = {"op": 0, "s": 0, "t": "READY", "d": ready}
                self.send_frame(json.dumps(ready).encode())
                server.gateway = self
                server.changed.notify_all()
            else:
                self.send_frame(struct.pack("!H", 4004), opcode=8)

    def read_frame(self):
        """The next text frame's JSON; None once the bot closes."""
        while True:
            head = self.rfile.read(2)
            if len(head) < 2 or head[0] & 0x0F == 8:
                return None
            size = head[1] & 0x7F
            if size > 125:
                size = int.from_bytes(self.rfile.read(2 if size == 126 else 8), "big")
            mask, body = self.rfile.read(4), self.rfile.read(size)
            if head[0] & 0x0F == 1:
                return json.loads(bytes(byte ^ mask[at % 4] for at, byte in enumerate(body)))

    def send_frame(self, data, opcode=1):
        size = len(data)
        length = bytes([size]) if size < 126 else b"\x7e" + struct.pack("!H", size)
        self.wfile.write(bytes([0x80 | opcode]) + length + data)
