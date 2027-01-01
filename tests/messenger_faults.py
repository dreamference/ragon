"""Faults for the messenger release tests, between the parts of a real node (`messenger_node`).

`FaultTap` stands on the app-server's socket and refuses the requests it is told to, or leaves
`experimentalApi` out of every sign-on as 0.9.11.1's bridges did (tracker #5397). `FailingModel` and
`VanishingModel` take the place of the model's handler for as long as a fault lasts, and
`FaultyTelegram` is a Bot API with a switch.
"""

import asyncio
import json
import time
from contextlib import suppress

from messenger_node import AppServerTap, NodeEndpoint, TelegramApi, TelegramHandler


class FaultTap(AppServerTap):
    """An `AppServerTap` that answers the methods in `refused` itself, each with its error message."""

    strips_experimental_api = False

    def __init__(self, front, upstream):
        super().__init__(front, upstream)
        self.refused = {}

    async def connection(self, reader, writer):
        up_reader, up_writer = await asyncio.open_unix_connection(self.upstream)
        waiting = {}
        ways = [
            self.requests(reader, up_writer, writer, waiting),
            self.relay(up_reader, writer, waiting, False),
        ]
        tasks = [asyncio.create_task(way) for way in ways]
        await asyncio.wait(tasks, return_when=asyncio.FIRST_COMPLETED)
        up_writer.close()
        writer.close()

    async def requests(self, reader, server, client, waiting):
        """Passes the client's frames on, whole messages at a time, but for the refused ones."""
        with suppress(asyncio.IncompleteReadError, ConnectionError):
            server.write(await reader.readuntil(b"\r\n\r\n"))
            frames = text = b""
            while True:
                frame, first, body = await self.frame(reader)
                if first & 0x0F > 1:  # not a text frame nor the rest of one
                    server.write(frame)
                    continue
                frames, text = frames + frame, text + body
                if not first & 0x80:
                    continue
                message = json.loads(text)
                self.note(message, waiting, True)
                method = message.get("method")
                if method in self.refused and "id" in message:
                    error = {"code": -32600, "message": self.refused[method]}
                    refusal = {"id": message["id"], "error": error}
                    self.note(refusal, waiting, False)
                    client.write(self.text_frame(refusal, masked=False))
                elif method == "initialize" and self.strips_experimental_api:
                    message["params"].get("capabilities", {}).pop("experimentalApi", None)
                    server.write(self.text_frame(message, masked=True))
                else:
                    server.write(frames)
                await server.drain()
                frames = text = b""

    @staticmethod
    def text_frame(message, *, masked):
        """One WebSocket text frame; a client's is masked, here with a key of zeros."""
        body, mask = json.dumps(message).encode(), 0x80 if masked else 0
        if len(body) < 126:
            head = bytes([0x81, mask | len(body)])
        elif len(body) < 1 << 16:
            head = bytes([0x81, mask | 126]) + len(body).to_bytes(2, "big")
        else:
            head = bytes([0x81, mask | 127]) + len(body).to_bytes(8, "big")
        return head + (bytes(4) if masked else b"") + body


class FailingModel(NodeEndpoint):
    """The model refuses each request; it said why, and no retry can help."""

    REASON = "the model server is out of memory"

    def answer(self, request):
        self.server.requests.append(request)
        self.reply(400, {"error": {"message": self.REASON, "type": "invalid_request_error"}})
        self.close_connection = True  # the next request is for the handler of that time


class VanishingModel(NodeEndpoint):
    """The model's connection ends in the middle of each answer."""

    def answer(self, request):
        self.server.requests.append(request)
        self.send_response(200)
        self.send_header("Content-Type", "text/event-stream")
        self.send_header("Connection", "close")
        self.end_headers()
        with suppress(BrokenPipeError, ConnectionResetError):
            self.send_event("response.created", response={"id": "resp_cut"})


class FaultyTelegram(TelegramApi):
    """A Bot API that refuses the calls of each method in `refuses`, and can lose confirmations.

    `refused` has each refused call, (method, parameters): the bridge tried it and nobody got it, so
    it is neither in `sent` nor in what a person's chat shows.
    """

    SECRET = "hunter2hunter2hunter2"
    REASON = "Bad Request: refused by the fixture"
    # What a server may put behind its reason: a credential on a line of its own, and too much of it.
    DESCRIPTION = f"\nAuthorization: Bearer sk-ragon-{SECRET}\n{'and more ' * 200}"

    def __init__(self):
        super().__init__()
        self.RequestHandlerClass = FaultyTelegramHandler
        self.refuses = set()
        self.refused = []
        self.loses_confirmations = False


class FaultyTelegramHandler(TelegramHandler):
    """One call of `FaultyTelegram`'s."""

    def do_POST(self):  # noqa: N802
        method = self.path.rsplit("/", 1)[-1]
        if method not in self.server.refuses:
            super().do_POST()
            return
        body = json.loads(self.rfile.read(int(self.headers.get("Content-Length", 0))) or b"{}")
        self.server.refused.append((method, body))
        # Telegram may quote the call it refuses: the chat and the message itself.
        why = f"{self.server.REASON}: {json.dumps(body)}{self.server.DESCRIPTION}"
        self.reply(400, {"ok": False, "error_code": 400, "description": why})

    def poll(self, offset):
        waiting = [each["update_id"] for each in self.server.updates]
        if self.server.loses_confirmations and waiting and offset > min(waiting):
            time.sleep(0.25)
            return []
        return super().poll(offset)
