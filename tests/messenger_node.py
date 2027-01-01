"""One node with accounts for the messenger release tests: only the messenger and the model are stand-ins.

`running` starts the real accounts service, signs a user in with the built `ragon login` and starts the
built `ragon web`, which starts its own app-server. The caller starts a bridge and pairs a chat:

    with messenger_node.running(claim, tmp_path) as node, TelegramApi() as telegram:
        node.start_telegram(telegram, claim())
        node.pair("telegram", telegram)
        question = node.question()
        telegram.say(question)
        telegram.wait_for(node.reply_to(question))

`wait_for` takes an answer of the model only as the whole text of a finished message in the chat and
topic the question came from. A fragment of a sentence of the bridge's own is enough for that sentence.
Leaving `TelegramApi` fails when an answer also went anywhere else.

A new messenger needs a stand-in with `say` and `wait_for` like `TelegramApi`'s, and its start here.
Needs RAGON_MESSENGER_BIN, the built release executable; without it a test skips, and fails under
RAGON_RELEASE_GATE=1.
"""

import asyncio
import html
import json
import os
import re
import secrets
import select
import shutil
import socket
import ssl
import subprocess
import time
import urllib.error
import urllib.request
from collections.abc import Iterator
from contextlib import ExitStack, contextmanager, suppress
from http.server import BaseHTTPRequestHandler, ThreadingHTTPServer
from pathlib import Path
from queue import Empty, Queue
from tempfile import TemporaryDirectory
from threading import Condition, Event, Thread
from typing import NamedTuple

import pytest
import test_messenger_round_trip as round_trip

from dreamference.accounts import AccountsJwt, AccountsOauth, AccountsService, AccountsStore
from dreamference.vllm_server.model_gate_tls import ModelGateTls

USER = "alice"
PASSWORD = "first-password-long-enough"
NODE_NAME = "box"
SIDECARS = Path(__file__).parent.parent / "ragon-rs" / "supervisor" / "sidecars"
ANSWER_START = "The model read "
QUESTION_ID = re.compile(r"question [0-9a-f]{12}")
# A question with this word is answered only after `node.server.release` is set.
HOLD = "Take your time."
# How a bridge's own sentences start when a question got no answer.
REFUSALS = ("could not", "couldn't", "not reachable", "did not start", "can't reach", "went wrong")


def built_ragon() -> str:
    """The release executable; a skip without one, a failure under the release gate."""
    return built("RAGON_MESSENGER_BIN", "ragon")


def built(variable, name) -> str:
    """The built program that `variable` names; a skip without one, a failure under the release gate."""
    binary = os.environ.get(variable)
    if not binary:
        if os.environ.get("RAGON_RELEASE_GATE") == "1":
            pytest.fail(f"RAGON_RELEASE_GATE=1 but {variable} names no built {name}")
        pytest.skip(f"set {variable} to the built {name}")
    return str(Path(binary).resolve(strict=True))


def last_question(request):
    """The id of the last question the model was asked, None for a request without one."""
    said = [item for item in request["input"] if item.get("role") == "user"]
    texts = [part.get("text") or "" for item in said for part in item.get("content", [])]
    asked = [(text, found) for text in texts for found in QUESTION_ID.findall(text)]
    return asked[-1] if asked else ("", None)


def until(condition, seconds, otherwise):
    """Waits for `condition()`; fails with `otherwise` after `seconds`."""
    deadline = time.monotonic() + seconds
    while not condition():
        if time.monotonic() > deadline:
            pytest.fail(otherwise)
        time.sleep(0.05)


# Set on what the gate passes on. `ragon web` asks the accounts service itself, without the gate.
THROUGH_GATE = "x-fixture-gate"


class NodeEndpoint(round_trip.MessengerEndpoint):
    """The Matrix and model stand-ins, in front of the real accounts service as a node's gate is.

    As that gate does, it answers HTTPS and plain HTTP on one port.
    """

    def setup(self):
        if self.request.recv(1, socket.MSG_PEEK) == b"\x16":
            self.request = self.server.tls.wrap_socket(self.request, server_side=True)
        super().setup()

    def finish(self):
        super().finish()
        self.request.close()

    def shut(self):
        """Answers 503 for a gate that is not open yet, whatever is asked of it."""
        gated = self.path.startswith(("/ragon/v1/", "/oauth/"))
        if not gated or self.server.gate_open.is_set():
            return False
        self.rfile.read(int(self.headers.get("Content-Length", 0)))
        self.reply(503, {})
        return True

    def do_GET(self):  # noqa: N802
        if self.shut():
            return
        if self.path == "/ragon/v1/info":
            box = {"node_id": "node-1", "name": NODE_NAME, "primary_id": "node-1"}
            issuer = AccountsService.issuer(NODE_NAME)
            self.reply(200, {**box, "primary_name": NODE_NAME, "issuer": issuer, "accounts": True})
        elif self.path == "/ragon/v1/ca.pem":
            self.send_response(200)
            self.send_header("Content-Length", str(len(self.server.authority)))
            self.end_headers()
            self.wfile.write(self.server.authority)
        elif self.path.startswith("/ragon/v1/"):
            self.forward("GET")
        else:
            super().do_GET()

    def do_POST(self):  # noqa: N802
        if self.shut():
            return
        if self.path.startswith(("/ragon/v1/", "/oauth/")):
            self.forward("POST")
        elif self.path == "/v1/responses":
            self.answer(self.read_body())
        else:
            super().do_POST()

    def do_DELETE(self):  # noqa: N802
        if not self.shut():
            self.forward("DELETE")

    def forward(self, method):
        length = int(self.headers.get("Content-Length", 0))
        keep = ("authorization", "content-type")
        request = urllib.request.Request(
            f"http://127.0.0.1:{self.server.accounts}{self.path}",
            data=self.rfile.read(length) if length else None,
            method=method,
            headers={name: value for name, value in self.headers.items() if name.lower() in keep}
            | {THROUGH_GATE: "1"},
        )
        try:
            with urllib.request.urlopen(request, timeout=20) as answer:
                self.reply(answer.status, json.loads(answer.read() or b"{}"))
        except urllib.error.HTTPError as refused:
            self.reply(refused.code, json.loads(refused.read() or b"{}"))

    def answer(self, request):
        """Streams the model's answer to the last question, which names that question's id."""
        self.server.requests.append(request)
        text, question = last_question(request)
        output = MessengerNode.reply_to(question) if question else round_trip.ANSWER
        number = len(self.server.requests)
        item = {"type": "message", "id": f"msg_{number}", "role": "assistant", "content": []}
        response = {"id": f"resp_{number}"}
        self.send_response(200)
        self.send_header("Content-Type", "text/event-stream")
        self.send_header("Connection", "close")
        self.end_headers()
        try:
            self.send_event("response.created", response=response)
            self.send_event("response.output_item.added", output_index=0, item=item)
            if HOLD in text:
                self.hold()
            place = {"item_id": item["id"], "output_index": 0, "content_index": 0}
            self.send_event("response.output_text.delta", **place, delta=output)
            item["content"] = [{"type": "output_text", "text": output, "annotations": []}]
            self.send_event("response.output_item.done", item=item)
            self.send_event("response.completed", response=response)
        except (BrokenPipeError, ConnectionResetError, ssl.SSLError):
            self.server.broken.append(question)
            self.server.interrupted.set()

    def hold(self):
        """Keeps the answer open; the comments show when the app-server closes it."""
        self.server.held.set()
        while not (self.server.release.wait(0.1) or self.server.stopping.is_set()):
            self.wfile.write(b": waiting\n\n")
            self.wfile.flush()


class Heard(NamedTuple):
    """What a person typed: who, in which chat and topic, and the words."""

    sender: int
    chat: int
    topic: int | None
    words: str


class Finished(NamedTuple):
    """A finished message of the bot as a person reads it."""

    chat: int
    topic: int | None
    words: str


def rendered(body):
    """The words of a finished message, without the marks of its format."""
    if "rich_message" in body:
        return plain(body["rich_message"].get("blocks") or [], "\n")
    text = body.get("text") or ""
    if body.get("parse_mode") == "HTML":
        return html.unescape(re.sub(r"<[^>]*>", "", text))
    return text


def plain(part, between=""):
    """The words of a rich message's `part`; `between` stands between the blocks of a list."""
    if isinstance(part, str):
        return part
    if isinstance(part, list):
        return between.join(plain(each) for each in part)
    for inner in ("blocks", "items", "cells"):
        if inner in part:
            return plain(part[inner], "\n")
    return plain(part.get("text") or "")


def topics_due(api, text, chat):
    """The topics of `chat` in which `text` may arrive.

    That is where its question came from, else where the chat last spoke. Without a topic there, one
    that the bot opened for the chat will do too.
    """
    if not isinstance(api, TelegramApi):  # the stand-in of another messenger has no topics
        return {None}
    asked = QUESTION_ID.search(text)
    named = [each for each in api.heard if asked and asked[0] in each.words]
    there = [each.topic for each in api.heard if each.chat == chat]
    due = (
        {each.topic for each in named if each.chat == chat} if named else set(there[-1:] or [None])
    )
    if None in due:
        due |= {topic for place, topic in opened_topics(api) if place == chat} - set(there)
    return due


def opened_topics(api):
    """(chat, topic) of each topic that the bot opened."""
    answers = [(chat, answer["result"]) for chat, answer in api.opened]
    return [(chat, made["message_thread_id"]) for chat, made in answers if isinstance(made, dict)]


class TelegramApi(ThreadingHTTPServer):
    """A Bot API on loopback for `ragon chat telegram serve --api-root`."""

    TOKEN = "123456:" + "A" * 35
    PHONE = 7
    POLL_SECONDS = 1.0
    # Two polls that are both open for this long are two sessions, not one that starts again.
    STEADY_SECONDS = 0.3

    def __init__(self):
        super().__init__(("127.0.0.1", 0), TelegramHandler)
        self.root = f"http://127.0.0.1:{self.server_port}"
        self.changed = Condition()
        self.updates = []
        self.heard = []  # what people typed, in order: `Heard`
        self.sent = []  # every call but the polls, in order: (method, parameters)
        self.opened = []  # (chat, the answer) for every topic that the bot asked for
        self.messages = Queue()  # the finished ones to a person, for `wait_for`
        self.number = 0
        self.asked = self.polls = self.most_polls = 0
        self.pollers = {}  # the handlers of the open polls, with when they began

    def __enter__(self):
        Thread(target=self.serve_forever, daemon=True).start()
        return self

    def __exit__(self, kind, *_):
        self.shutdown()
        self.server_close()
        if kind is None:
            self.check_places()

    def say(self, text, *, user=PHONE, **fields):
        """The person `user` types `text` in their private chat; `fields` go into the message.

        A private chat has its person's number at Telegram. Another `chat` in `fields` is where the
        message goes, and where its answer belongs.
        """
        person = {"id": user, "is_bot": False, "first_name": "Phone"}
        chat = {"id": user, "type": "private"}
        with self.changed:
            self.number += 1
            message = {"message_id": self.number, "from": person, "chat": chat, "text": text}
            message |= {"date": int(time.time()), **fields}
            words = message.get("text") or message.get("caption") or ""
            topic = message.get("message_thread_id")
            self.heard.append(Heard(user, message["chat"]["id"], topic, words))
            self.updates.append({"update_id": self.number, "message": message})
            self.changed.notify_all()

    def wait_for(self, text, *, user=PHONE, seconds=30):
        """The parameters of the next finished message in the chat `user` that says `text`.

        An answer of the model must be the whole message, in the topic of its question. Of a sentence
        of the bridge's own a part is enough. A draft or an edit is no finished message. The wait ends
        with a failure when `text` arrives in the wrong place, with more around an answer, or when the
        bridge tells of a failure that `text` does not name.
        """
        deadline = time.monotonic() + seconds
        answer = text.startswith(ANSWER_START)
        named = any(refusal in text.lower() for refusal in REFUSALS)
        seen, others = [], []
        try:
            while True:
                try:
                    body = self.messages.get(timeout=max(0, deadline - time.monotonic()))
                except Empty:
                    pytest.fail(f"no {text!r} on the phone in {seconds} s, it got: {seen!r}")
                said, topic = rendered(body), body.get("message_thread_id")
                if body.get("chat_id") != user:
                    assert not (answer and text in said), f"{text!r} went to another chat: {body!r}"
                    others.append(body)
                    continue
                seen.append(body)
                if not named and any(refusal in said.lower() for refusal in REFUSALS):
                    pytest.fail(f"waited for {text!r}, the phone got: {seen!r}")
                if text not in said:
                    continue
                assert not answer or said == text, f"the answer {text!r} came as {said!r}"
                due = topics_due(self, text, user)
                assert topic in due, f"{text!r} came in topic {topic}, not in one of {due}"
                return body
        finally:
            # What another chat got is still unread there.
            with self.messages.mutex:
                self.messages.queue.extendleft(reversed(others))
                self.messages.not_empty.notify_all()

    def transcript(self, chat=None):
        """Every finished message in order, or those of one chat."""
        bodies = [body for method, body in list(self.sent) if method in FINISHED]
        said = [
            Finished(body.get("chat_id"), body.get("message_thread_id"), rendered(body))
            for body in bodies
        ]
        return [each for each in said if chat in (None, each.chat)]

    def check_places(self):
        """Fails when something about a question went to a place where nobody asked it."""
        for method, body in list(self.sent):
            for asked in set(QUESTION_ID.findall(json.dumps(body, ensure_ascii=False))):
                if not any(asked in each.words for each in self.heard) or "chat_id" not in body:
                    continue  # not typed here: a recording's words, say
                chat = body["chat_id"]
                known = any(asked in each.words and each.chat == chat for each in self.heard)
                right = known and body.get("message_thread_id") in topics_due(self, asked, chat)
                right = right or (known and method not in PLACED)
                assert right, f"{asked!r} was not asked where this {method} went: {body!r}"

    def forget_polls(self):
        """Counts the polls anew once those of a bridge that was stopped have run out."""
        with self.changed:
            assert self.changed.wait_for(lambda: not self.polls, 5), "a stopped bridge still polls"
            self.most_polls = 0

    def wait_for_poll(self, seconds=30):
        """Until a bridge asks for updates again."""
        with self.changed:
            before = self.asked
            assert self.changed.wait_for(lambda: self.asked > before, seconds), "no poll came"

    def wait_for_steady_poll(self, seconds=30):
        """Until one poll that is open now has been so for longer than two sessions' could overlap."""
        with self.changed:
            before = self.asked

        def steady():
            now = time.monotonic()
            with self.changed:
                ages = [now - began for began in self.pollers.values()]
            return self.asked > before and any(age > self.STEADY_SECONDS for age in ages)

        until(steady, seconds, "no poll stays open")


# The methods that leave a message for good, and those that name the topic they write in.
FINISHED = ("sendMessage", "sendRichMessage")
PLACED = (*FINISHED, "sendMessageDraft", "sendRichMessageDraft")


class TelegramHandler(BaseHTTPRequestHandler):
    """One Bot API call."""

    protocol_version = "HTTP/1.1"

    def log_message(self, message_format, *args):
        return

    def do_POST(self):
        body = json.loads(self.rfile.read(int(self.headers.get("Content-Length", 0))) or b"{}")
        self.call_body = body
        method = self.path.rsplit("/", 1)[-1]
        if self.path != f"/bot{TelegramApi.TOKEN}/{method}":
            return self.reply(401, {"ok": False, "error_code": 401, "description": "Unauthorized"})
        if method == "getUpdates":
            return self.reply(200, {"ok": True, "result": self.poll(body.get("offset", 0))})
        with self.server.changed:
            self.server.sent.append((method, body))
            number = 1000 + len(self.server.sent)
        if method in FINISHED and (
            not isinstance(body.get("chat_id"), int) or not rendered(body).strip()
        ):
            why = "Bad Request: message text is empty"
            return self.reply(400, {"ok": False, "error_code": 400, "description": why})
        result = True
        if method == "getMe":
            result = {"id": 55, "is_bot": True, "first_name": "Box", "username": "box_test_bot"}
        elif method.startswith("send") and not method.endswith(("Draft", "Action")):
            chat = {"id": body.get("chat_id"), "type": "private"}
            result = {"message_id": number, "date": int(time.time()), "chat": chat}
        answer = {"ok": True, "result": result}
        if method == "createForumTopic":
            # A stand-in with topics puts the new one into this answer before it leaves.
            self.server.opened.append((body.get("chat_id"), answer))
        return self.reply(200, answer)

    do_GET = do_POST  # noqa: N815

    def poll(self, offset):
        """The updates from `offset` on; as at Telegram, asking for one confirms those before it."""
        server, began = self.server, time.monotonic()
        with server.changed:
            server.asked += 1
            server.polls += 1
            server.most_polls = max(server.most_polls, 1)
            server.pollers[self] = began
            server.changed.notify_all()
            server.updates = [each for each in server.updates if each["update_id"] >= offset]
            while not server.updates and time.monotonic() < began + server.POLL_SECONDS:
                if self.hung_up():
                    break
                since = [time.monotonic() - start for start in server.pollers.values()]
                steady = sum(age > server.STEADY_SECONDS for age in since)
                server.most_polls = max(server.most_polls, steady)
                server.changed.wait(0.05)
            del server.pollers[self]
            server.polls -= 1
            server.changed.notify_all()
            return list(server.updates)

    def hung_up(self):
        """Whether the bridge gave this call up, as one does that stops or starts again."""
        readable, _, _ = select.select([self.connection], [], [], 0)
        with suppress(ConnectionError):
            return bool(readable) and not self.connection.recv(1, socket.MSG_PEEK)
        return True

    def reply(self, status, body):
        data = json.dumps(body).encode()
        with suppress(BrokenPipeError, ConnectionResetError):
            self.send_response(status)
            self.send_header("Content-Type", "application/json")
            self.send_header("Content-Length", str(len(data)))
            self.end_headers()
            self.wfile.write(data)
        # Only what Telegram took is on the phone.
        if status == 200 and self.path.rsplit("/", 1)[-1] in FINISHED:
            self.server.messages.put(self.call_body)


class Call:
    """One request to the app-server: `answer` is the whole reply, None until it came."""

    def __init__(self, method, params):
        self.method, self.params = method, params
        self.answer = None

    @property
    def result(self):
        return (self.answer or {}).get("result")

    @property
    def error(self):
        """Why the request did not succeed; a reply without a result is none."""
        if self.answer is None:
            return {"message": "no answer came"}
        if "error" in self.answer:
            return self.answer["error"] or {"message": "an empty error"}
        if not isinstance(self.result, dict):
            return {"message": "an answer without a result"}
        return None


class AppServerTap:
    """Stands on the app-server's socket and keeps each request the web server passes on.

    `log` has every request as a `Call` from when it was sent, `events` what the app-server told of
    itself, (method, parameters). `calls` holds (method, parameters, why it failed or None), once the
    answer is there.
    """

    def __init__(self, front, upstream):
        self.front, self.upstream = front, upstream
        self.calls, self.log, self.events = [], [], []

    def __enter__(self):
        until(self.upstream_answers, 30, "the app-server does not listen")
        self.loop = asyncio.new_event_loop()
        self.front.parent.mkdir(mode=0o700, exist_ok=True)
        self.door = self.loop.run_until_complete(
            asyncio.start_unix_server(self.connection, self.front)
        )
        self.thread = Thread(target=self.loop.run_forever, daemon=True)
        self.thread.start()
        return self

    def __exit__(self, *_):
        asyncio.run_coroutine_threadsafe(self.hang_up(), self.loop).result(10)
        self.loop.call_soon_threadsafe(self.loop.stop)
        self.thread.join()
        self.loop.close()

    def upstream_answers(self):
        with socket.socket(socket.AF_UNIX) as probe:
            return probe.connect_ex(str(self.upstream)) == 0

    async def hang_up(self):
        """Takes no more connections and ends the open ones."""
        self.door.close()
        tasks = asyncio.all_tasks() - {asyncio.current_task()}
        for task in tasks:
            task.cancel()
        await asyncio.gather(*tasks, return_exceptions=True)

    def on(self, thread, method=None):
        """The requests about `thread`, those of one `method` or all, in order."""
        return [
            call
            for call in list(self.log)
            if call.params.get("threadId") == thread and method in (None, call.method)
        ]

    def turn(self, question):
        """(thread, turn) that the app-server started for `question`."""
        asked = QUESTION_ID.search(question)[0]
        (started,) = [
            call
            for call in list(self.log)
            if call.method == "turn/start" and asked in json.dumps(call.params["input"])
        ]
        assert not started.error, started.error
        return started.params["threadId"], started.result["turn"]["id"]

    def start_of(self, thread):
        """The request that `thread` came from."""
        (start,) = [
            call
            for call in list(self.log)
            if call.method == "thread/start"
            and ((call.result or {}).get("thread") or {}).get("id") == thread
        ]
        return start

    def wait_for_end(self, thread, turn, seconds=30):
        """How the app-server says that `turn` ended: its status."""

        def ends():
            return [
                told["turn"]["status"]
                for method, told in list(self.events)
                if method == "turn/completed"
                and (told["threadId"], told["turn"]["id"]) == (thread, turn)
            ]

        until(ends, seconds, f"turn {turn} did not end")
        return ends()[0]

    def check(self, seconds=10):
        """Until every request was answered; fails when one was not, or was refused."""
        with suppress(pytest.fail.Exception):
            until(lambda: all(call.answer for call in list(self.log)), seconds, "")
        failed = [(call.method, call.error) for call in list(self.log) if call.error]
        assert not failed, f"the app-server did not take: {failed!r}"

    async def connection(self, reader, writer):
        up_reader, up_writer = await asyncio.open_unix_connection(self.upstream)
        waiting = {}
        ways = [(reader, up_writer, waiting, True), (up_reader, writer, waiting, False)]
        tasks = [asyncio.create_task(self.relay(*way)) for way in ways]
        try:
            await asyncio.wait(tasks, return_when=asyncio.FIRST_COMPLETED)
        finally:
            for task in tasks:
                task.cancel()
            await asyncio.gather(*tasks, return_exceptions=True)
            up_writer.close()
            writer.close()

    async def relay(self, reader, writer, waiting, to_server):
        with suppress(asyncio.IncompleteReadError, ConnectionError):
            writer.write(await reader.readuntil(b"\r\n\r\n"))
            text = b""
            while True:
                frame, first, body = await self.frame(reader)
                writer.write(frame)
                await writer.drain()
                opcode, last = first & 0x0F, first & 0x80
                if opcode > 1:  # not a text frame nor the rest of one
                    continue
                text += body
                if last:
                    self.note(json.loads(text), waiting, to_server)
                    text = b""

    @staticmethod
    async def frame(reader):
        """One WebSocket frame: as it came, its first byte, and its content."""
        head = await reader.readexactly(2)
        size, more = head[1] & 0x7F, b""
        if size > 125:
            more = await reader.readexactly(2 if size == 126 else 8)
            size = int.from_bytes(more, "big")
        key = await reader.readexactly(4) if head[1] & 0x80 else b""
        body = await reader.readexactly(size)
        clear = bytes(byte ^ key[at % 4] for at, byte in enumerate(body)) if key else body
        return head + more + key + body, head[0], clear

    def note(self, message, waiting, to_server):
        if "method" in message:
            params = message.get("params") or {}
            if to_server and "id" in message:
                waiting[message["id"]] = Call(message["method"], params)
                self.log.append(waiting[message["id"]])
            elif not to_server and "id" not in message:
                self.events.append((message["method"], params))
        elif not to_server and message.get("id") in waiting:
            call = waiting.pop(message["id"])
            call.answer = message
            self.calls.append((call.method, call.params, call.error))


class MessengerNode:
    """A running node: `server` is its gate with the model, `ragon` its command line."""

    def __init__(self, stack, binary, home, server):
        self.stack, self.binary, self.home, self.server = stack, binary, home, server
        self.codex_home = home / ".ragon"
        self.chat = self.codex_home / "chat"
        self.env = {}
        self.service_key = ""
        self.checks = []  # what the accounts service was asked: `Check`
        self.home_mark = ""  # words that stand in every request of this home's app-server

    @staticmethod
    def question(text="What is the capital of France?"):
        """A question nobody can answer without having read it: it carries an id of its own."""
        return f"{text} (question {secrets.token_hex(6)})"

    @staticmethod
    def reply_to(question):
        """What the model answers to `question`."""
        return ANSWER_START + QUESTION_ID.search(question)[0]

    def ragon(self, *args, stdin=""):
        """Runs one `ragon` command as the node's user and returns what it printed."""
        done = subprocess.run(
            [self.binary, *args],
            input=stdin,
            env=self.env,
            capture_output=True,
            text=True,
            timeout=60,
        )
        assert done.returncode == 0, f"ragon {args[0]}: {done.stderr[-400:]}"
        return done.stdout

    def start(self, *args, **env):
        """Starts `ragon *args` until the node ends; close the returned stack to stop it before."""
        with ExitStack() as stack:
            stack.enter_context(
                round_trip.foreground(self.binary, list(args), self.home, {**self.env, **env})
            )
            started = stack.pop_all()
        self.stack.push(started)
        return started

    def start_web(self, port, web_env=None):
        """Starts `ragon web` on `port`; `node.web.close()` stops it before the node ends."""
        ready = self.codex_home / "web" / "server.json"
        ready.unlink(missing_ok=True)  # an earlier one's
        args = ["web", "serve", "--port", str(port)]
        if self.server.accounts:
            args += ["--accounts-port", str(self.server.accounts)]
        with ExitStack() as stack:
            env = {**self.env, **(web_env or {})}
            web = stack.enter_context(round_trip.foreground(self.binary, args, self.home, env))
            round_trip.wait_for_web(web, ready.parent)
            self.web = stack.pop_all()
        self.web_port = port
        self.stack.push(self.web)

    def start_bridge(self, *args):
        """Starts a bridge with the node's own key, which redeems pairing codes."""
        return self.start("chat", *(args or ["serve"]), RAGON_API_KEY=self.service_key)

    def start_telegram(self, api, port):
        """Sets Telegram up for `api` and starts the bridge as the node's supervisor does."""
        (self.chat / "secrets").mkdir(exist_ok=True)
        (self.chat / "secrets" / "telegram-bot-token").write_text(api.TOKEN + "\n")
        (self.chat / "telegram.json").write_text(json.dumps({"consented": 1, "users": []}))
        state = self.home / "telegram-state"
        options = ["--port", str(port), "--state-dir", str(state), "--api-root", api.root]
        return self.start_bridge("telegram", "serve", *options)

    @contextmanager
    def supervising_telegram(self, api, port, engine_port):
        """The node's supervisor with the Telegram bridge, its only sidecar, up and healthy."""
        bridge = SupervisedTelegram(self, api, port)
        self.env["RAGON_NODE_DIR"] = str(bridge.root)  # `ragon pair` prepares this bridge too
        with bridge.supervisor(engine_port):
            yield bridge

    def allow_desk_work(self, folder):
        """Turns `/desk` on, with `folder` for it; a bridge reads this when it starts."""
        folder.mkdir()
        settings = self.codex_home / "config.toml"
        table = "[features]\n"
        written = settings.read_text()
        assert written.count(table) == 1, "ragon wrote no [features] table to add desk work to"
        settings.write_text(written.replace(table, table + "desk_work = true\n"))
        config = Path(self.env["DREAMFERENCE_CONFIG_PATH"])
        config.write_text(f"[chat]\ndesk_folder = {json.dumps(str(folder))}\n")

    def code(self, kind):
        """A pairing code for the signed-in user, from `ragon pair`."""
        code = re.search(rf"Pairing code for {kind}: (\w{{6}})\b", self.ragon("pair", kind))
        assert code, f"`ragon pair {kind}` gave no code"
        return code[1]

    def pair(self, kind, messenger):
        """Types a new pairing code in the chat, which the bridge redeems at the accounts service."""
        messenger.say(self.code(kind))
        messenger.wait_for(f"Paired to {USER}")

    def binding_key(self, chat, folder=None):
        """The key that the bridge of `folder` got for `chat`, such as "telegram:7"."""
        bindings = json.loads(((folder or self.chat) / "bindings.json").read_text())["bindings"]
        assert bindings[chat]["username"] == USER
        return next(iter(each["key"] for each in bindings.values() if each["chat"] == chat))

    def web_checked(self, key):
        """Whether `ragon web` had `key` confirmed as the binding of the signed-in user."""
        return any(
            check.key == key
            and not check.through_gate
            and check.path == "/ragon/v1/users/me"
            and (check.status, check.username, check.binding) == (200, USER, True)
            for check in list(self.checks)
        )

    def account(self, method, path):
        """Calls the accounts service as the signed-in user, as the Account page does."""
        token = re.search(
            r'"access_token":\s*"([^"]+)"', (self.codex_home / "auth.json").read_text()
        )
        request = urllib.request.Request(
            f"http://127.0.0.1:{self.server.accounts}{path}",
            method=method,
            headers={"Authorization": f"Bearer {token[1]}"},
        )
        with urllib.request.urlopen(request, timeout=20) as answer:
            return json.loads(answer.read() or b"{}")

    def bridge_log(self):
        return (self.home / "chat.log").read_text()

    def wait_for_log(self, text, seconds=60):
        """Until the running bridge's log holds `text`."""
        until(lambda: text in self.bridge_log(), seconds, f"no {text!r} in the bridge's log")

    def wait_for_call(self, method, seconds=30):
        """Until the app-server answered a `method` request (with `tap` only)."""
        calls = self.tap.calls
        until(lambda: any(each[0] == method for each in calls), seconds, f"no {method} came")

    def expire_codes(self):
        """Every pairing code given out until now is past its time."""
        with self.server.store.db as db:
            db.execute("UPDATE pairing_codes SET expires = 1")

    def model_read(self, question):
        """Whether the model got `question` as the user's words, from this home's app-server."""
        requests = [
            each for each in self.server.requests if round_trip.model_saw_phone(each, question)
        ]
        at_home = [each for each in requests if self.home_mark in json.dumps(each)]
        assert at_home or not requests, f"{question!r} came from another home"
        return bool(at_home)


class SupervisedTelegram:
    """`ragon chat telegram serve` under the node's supervisor, from the descriptor that it ships.

    Needs RAGON_SUPERVISOR_BIN, the built `ragon-supervisor`, with `ragon-standin-engine` beside it for
    the model server. The launcher has the same supervisor as `ragon server` on Windows and macOS.
    The bridge has a folder of its own, the node's service key in a file, and finds `ragon web` by the
    node's folder. Only the Bot API's address is added to the descriptor.
    """

    ID = "bridge-telegram"

    def __init__(self, node, api, port):
        self.node, self.port = node, port
        self.program = built("RAGON_SUPERVISOR_BIN", "ragon-supervisor")
        self.root = node.home / "node"
        self.folder, self.state = self.root / self.ID, self.root / "node"
        self.sidecars = self.root / "sidecars"
        secret = self.root / "secrets"
        for folder in (self.folder, self.state, self.sidecars, secret):
            folder.mkdir(mode=0o700, parents=True)
        (secret / "telegram-bot-token").write_text(api.TOKEN + "\n")
        (secret / "service-key").write_text(node.service_key + "\n")
        for each in secret.iterdir():
            each.chmod(0o600)
        (self.folder / "telegram.json").write_text(json.dumps({"consented": 1, "users": []}))
        (self.root / "web").symlink_to(node.home)
        shutil.copy(SIDECARS / "policy.json", self.sidecars)
        descriptor = json.loads((SIDECARS / f"{self.ID}.json").read_text())
        descriptor["program"] = node.binary
        descriptor["args"] += ["--api-root", api.root]
        (self.sidecars / f"{self.ID}.json").write_text(json.dumps(descriptor))
        settings = {self.ID: {"ports": {"http": port}}}
        (self.root / "sidecars.json").write_text(json.dumps(settings))

    @contextmanager
    def supervisor(self, engine_port):
        engine = Path(self.program).with_name("ragon-standin-engine")
        args = ["server", "run", "--state-dir", str(self.state), "--port", str(engine_port)]
        args += [
            "--sidecars-dir",
            str(self.sidecars),
            "--",
            str(engine),
            "--port",
            str(engine_port),
        ]
        with round_trip.foreground(self.program, args, self.node.home, self.node.env):
            try:
                self.wait_until_up()
                yield
            finally:
                self.command("stop", "--state-dir", str(self.state))

    def command(self, *words):
        """One `server` command to the running supervisor."""
        command = [self.program, "server", *words]
        done = subprocess.run(
            command, env=self.node.env, capture_output=True, text=True, timeout=60
        )
        assert done.returncode == 0, done.stdout + done.stderr

    def line(self):
        """What the supervisor says of the bridge."""
        told = self.state / "sidecars.txt"
        lines = told.read_text().splitlines() if told.exists() else []
        return next((line for line in lines if f"({self.ID})" in line), "")

    def start(self):
        """Starts the bridge again after `stop`."""
        self.command("sidecar", "start", self.ID, "--state-dir", str(self.state))
        self.wait_until_up()

    def wait_until_up(self):
        """Until the supervisor finds the bridge healthy; its first start must get there."""
        until(lambda: self.is_up() or "restart" in self.line(), 40, "the bridge is not up")
        assert self.is_up(), f"the bridge is not up: {self.line()!r}"

    def is_up(self):
        return f"({self.ID}): running" in self.line()

    def stop(self):
        self.command("sidecar", "stop", self.ID, "--state-dir", str(self.state))
        until(lambda: "): stopped" in self.line(), 30, "the bridge does not stop")

    def log(self):
        return "".join(each.read_text() for each in self.root.rglob(f"{self.ID}.log"))


class Check(NamedTuple):
    """One request to the accounts service with a credential, and whose it is."""

    method: str
    path: str
    key: str
    through_gate: bool
    status: int
    username: str | None
    binding: bool


class WatchedAccounts(AccountsOauth):
    """The real accounts, which also keep who asked what."""

    checks: list

    def handle(self, method, path, headers, body):
        answer = super().handle(method, path, headers, body)
        status, _, said = answer
        key = headers.get("authorization", "").removeprefix("Bearer ")
        said = said if isinstance(said, dict) else {}
        whose = said.get("username"), said.get("binding_verified") is True
        self.checks.append(Check(method, path, key, THROUGH_GATE in headers, status, *whose))
        return answer


@contextmanager
def accounts_service(tmp_path, checks=None):
    """The real accounts service with one user: its port, the node's own key and the store.

    Each request is added to `checks`.
    """
    store = AccountsStore(
        tmp_path / "accounts.db", primary_name=NODE_NAME, audit_sink=lambda _l: None
    )
    signer = AccountsJwt(
        tmp_path / "key.pem", AccountsService.issuer(NODE_NAME), "node-1", NODE_NAME
    )
    store.create_user(USER, PASSWORD)
    accounts = WatchedAccounts(store, signer, log=lambda _l: None)
    accounts.checks = [] if checks is None else checks
    service = AccountsService.server(accounts, port=0)
    try:
        bridge = store.ensure_service_account("node-1")["username"]
        key = store.mint_key(bridge, "node")
        thread = Thread(target=service.serve_forever)
        thread.start()
        try:
            yield service.server_address[1], key, store
        finally:
            service.shutdown()
            thread.join()
    finally:
        service.server_close()


@contextmanager
def running(
    claim, tmp_path, *, tap=None, settings="[chat]\n", web_env=None
) -> Iterator[MessengerNode]:
    """A node with accounts, its user signed in and `ragon web` up.

    With `tap`, `AppServerTap` or a class like it, the app-server is started here and `node.tap` keeps
    its requests; without, `ragon web` starts it by itself. `web_env` is added to the environment of
    `ragon web` alone.
    """
    tap = AppServerTap if tap is True else tap
    binary = built_ragon()
    home = tmp_path / "home"
    (home / ".ragon" / "chat").mkdir(parents=True)
    # The sign-in takes this machine's own node at its word by the id and authority installed here.
    tls = ModelGateTls.ensure(home / ".local/share/dreamference/tls", ["localhost"])
    node_id = home / ".config/dreamference/node-id"
    node_id.parent.mkdir(parents=True)
    node_id.write_text("node-1")
    config = node_id.with_name("config.toml")
    config.write_text(settings)
    with ExitStack() as stack:
        runtime = stack.enter_context(TemporaryDirectory(prefix="ragon-msg-"))
        checks = []
        accounts, service_key, store = stack.enter_context(accounts_service(tmp_path, checks))
        server, port = stack.enter_context(
            round_trip.endpoint(claim, slow=False, handler=NodeEndpoint)
        )
        server.accounts, server.store = accounts, store
        server.authority = (tls / "ca.pem").read_bytes()
        server.tls = ssl.SSLContext(ssl.PROTOCOL_TLS_SERVER)
        server.tls.load_cert_chain(tls / "server.pem", tls / "server.key")
        server.gate_open, server.held, server.release = Event(), Event(), Event()
        server.gate_open.set()
        node = MessengerNode(stack, binary, home, server)
        node.service_key, node.checks = service_key, checks
        node.home_mark = f"These are the notes of home {secrets.token_hex(6)}."
        (node.codex_home / "AGENTS.md").write_text(node.home_mark + "\n")
        node.env = {
            "PATH": os.defpath,
            "HOME": str(home),
            "CODEX_HOME": str(node.codex_home),
            "XDG_RUNTIME_DIR": runtime,
            "DREAMFERENCE_VLLM_HOST": f"https://localhost:{server.server_port}",
            "DREAMFERENCE_CONFIG_PATH": str(config),
            "DREAMFERENCE_RAGON_GMAIL": "false",
        }
        node.ragon("login", "--username", USER, "--password-stdin", stdin=PASSWORD + "\n")
        if tap:
            upstream = Path(runtime) / "app-server.sock"
            node.start("app-server", "--listen", f"unix://{upstream}")
            front = Path(runtime) / "ragon" / "app-server.sock"
            node.tap = stack.enter_context(tap(front, upstream))
        node.start_web(port, web_env)
        yield node
