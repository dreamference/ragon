"""Approvals, stop, topics and groups, for the release tests on `messenger_node`.

`running` gives `messenger_node`'s node a model that also calls a tool and can wait in the middle of
an answer. The rest are the messengers' stand-ins with buttons, reactions, topics and groups.
"""

import base64
import json
import ssl
import subprocess
import time
from contextlib import contextmanager
from http.server import SimpleHTTPRequestHandler, ThreadingHTTPServer
from itertools import count
from pathlib import Path
from threading import Thread
from unittest.mock import patch
from urllib.parse import unquote, urlsplit

import messenger_node
import test_messenger_round_trip as round_trip
from messenger_discord import APPLICATION, DiscordApi, DiscordHandler
from messenger_node import HOLD, TelegramApi, TelegramHandler, until
from messenger_signal_phone import (
    OWNER,
    SignalPhone,
    set_up_signal,
    signal_binary,
    signal_service,
)

RUN = "Run the command."
RICH = "Answer at length."
COMMAND_TOOLS = {"exec_command": "cmd", "shell_command": "command"}


def question_id(question):
    return messenger_node.QUESTION_ID.search(question)[0]


def first_words(question):
    """What the model writes before it waits, for a question with HOLD."""
    return "So far on " + question_id(question)


def long_answer(question):
    """A formatted answer of a few thousand characters that ends with the question's id."""
    rows = "\n".join(f"| {number} | row {number} |" for number in range(1, 20))
    steps = "\n".join(f"{number}. Step **{number}** of the plan." for number in range(1, 40))
    end = messenger_node.MessengerNode.reply_to(question)
    return f"# Plan\n\n{steps}\n\n| n | name |\n|---|---|\n{rows}\n\n```sh\necho done\n```\n\n{end}"


class PeopleEndpoint(messenger_node.NodeEndpoint):
    """The node's model and Matrix. The question's words say what the model does.

    With RUN it asks to run `server.command` outside the sandbox before it answers, with HOLD it writes
    `first_words` and then waits for `server.release`, with RICH it gives `long_answer`.
    """

    def answer(self, request):
        server = self.server
        text, question = messenger_node.last_question(request)
        if question is None:
            super().answer(request)
            return
        server.requests.append(request)
        number = len(server.requests)
        response = {"id": f"resp_{number}"}
        call = {"type": "function_call", "id": f"fc_{number}", "call_id": f"call {question}"}
        ran = [item for item in request["input"] if item.get("type") == "function_call_output"]
        self.send_response(200)
        self.send_header("Content-Type", "text/event-stream")
        self.send_header("Connection", "close")
        self.end_headers()
        try:
            self.send_event("response.created", response=response)
            if RUN in text and not any(item["call_id"] == call["call_id"] for item in ran):
                offered = {tool.get("name") for tool in request.get("tools", [])}
                [name] = [tool for tool in COMMAND_TOOLS if tool in offered][:1] or ["no_tool"]
                arguments = {COMMAND_TOOLS.get(name, "cmd"): server.command}
                arguments |= {"sandbox_permissions": "require_escalated", "justification": "a test"}
                call |= {"name": name, "arguments": json.dumps(arguments)}
                self.send_event("response.output_item.done", item=call)
            else:
                self.words(text, question, number)
            self.send_event("response.completed", response=response)
        except (BrokenPipeError, ConnectionResetError, ssl.SSLError):
            server.closed.append(question)

    def words(self, text, question, number):
        """The answer itself."""
        item = {"type": "message", "id": f"msg_{number}", "role": "assistant", "content": []}
        place = {"item_id": item["id"], "output_index": 0, "content_index": 0}
        self.send_event("response.output_item.added", output_index=0, item=item)
        whole = (
            long_answer(question)
            if RICH in text
            else messenger_node.MessengerNode.reply_to(question)
        )
        parts = [whole]
        if HOLD in text:
            parts = [first_words(question) + "\n\n", whole]
        for part in parts:
            self.send_event("response.output_text.delta", **place, delta=part)
            if part is not whole:
                self.server.waiting.append(question)
                self.hold()
        output = "".join(parts)
        item["content"] = [{"type": "output_text", "text": output, "annotations": []}]
        self.send_event("response.output_item.done", item=item)

    def do_GET(self):  # noqa: N802
        """Matrix' sync gives what `MatrixRooms` put there."""
        if self.path.startswith("/_matrix/client/v3/sync") and self.server.events:
            self.reply(200, self.server.events.pop(0))
        else:
            super().do_GET()

    def do_PUT(self):  # noqa: N802
        path = unquote(urlsplit(self.path).path)
        before, _, number = path.rpartition("/send/m.room.message/")
        body = self.read_body()
        if before:
            self.server.shown.append((before.rpartition("/")[2], "$bot-" + number, body))
        self.reply(200, {"event_id": "$bot-" + number})


@contextmanager
def running(claim, tmp_path, *, settings="", **options):
    """`messenger_node.running` with `PeopleEndpoint`.

    The command it may run adds a line to `node.marker`; `settings` is added to the user's
    configuration file.
    """
    with (
        patch.object(messenger_node, "NodeEndpoint", PeopleEndpoint),
        messenger_node.running(claim, tmp_path, **options) as node,
    ):
        node.marker = tmp_path / "ran"
        node.server.command = f"echo ran >> {node.marker}"
        node.server.waiting, node.server.closed = [], []
        node.server.events, node.server.shown = [], []
        config = tmp_path / "home/.config/dreamference/config.toml"
        config.write_text(config.read_text() + settings)
        yield node


class Forge(ThreadingHTTPServer):
    """A node's own git forge with one repository, for a group's folder.

    The list of repositories comes from its API and the clone over HTTP, each with the phone's token.
    `env` is what the node's supervisor tells `ragon web`, which then looks for the forge's port.
    """

    REPO = "team/site"
    TOKEN = "forge-fixture-token"

    def __init__(self, folder):
        super().__init__(("127.0.0.1", 0), ForgeHandler)
        self.files, self.node_dir = folder / "repositories", folder / "node"
        state = self.node_dir / "node"
        state.mkdir(parents=True)
        forge = {"id": "forge", "state": "running", "port": self.server_port}
        (state / "sidecars-state.json").write_text(json.dumps([forge]))
        self.env = {"RAGON_NODE_DIR": str(self.node_dir), "RAGON_NODE_STATE_DIR": str(state)}
        source, bare = folder / "source", self.files / f"{self.REPO}.git"
        person = ["-c", "user.name=t", "-c", "user.email=t@example.test"]
        for command in (
            ["init", "-q", "-b", "main", str(source)],
            ["-C", str(source), *person, "commit", "-q", "--allow-empty", "-m", "start"],
            ["clone", "-q", "--bare", str(source), str(bare)],
            ["-C", str(bare), "update-server-info"],
        ):
            subprocess.run(["git", *command], check=True)

    def __enter__(self):
        Thread(target=self.serve_forever, daemon=True).start()
        return self

    def __exit__(self, *_):
        self.shutdown()
        self.server_close()

    def give_to(self, node, messenger, group):
        """`group folder set`, as the owner does it; returns the checkout.

        The node knows the group's checkout already and lost its folder: it clones and makes the work
        tree anew. Only for a checkout it does not know it wants 155 GB free, more than a test may ask.
        """
        (node.codex_home / "web" / "forge-phone-token").write_text(self.TOKEN + "\n")
        known = node.codex_home / "chat-repos"
        known.mkdir(mode=0o700)
        record = {"thread": "group-checkout", "repo": self.REPO, "bridge": messenger, "chat": group}
        record |= {"dir": str(known / self.REPO / f"{messenger}-group-checkout"), "base": "main"}
        record |= {"device": "", "read_only": False, "created": 1, "last_used": 1}
        (known / "index.json").write_text(json.dumps([record]))
        said = node.ragon("chat", messenger, "group", "folder", "set", group, self.REPO)
        checkout = Path(said.partition(" now run in ")[2].partition(", a checkout of ")[0])
        assert (checkout / ".git").exists(), f"no checkout: {said!r}"
        return checkout


class ForgeHandler(SimpleHTTPRequestHandler):
    def __init__(self, request, address, server):
        super().__init__(request, address, server, directory=str(server.files))

    def log_message(self, message_format, *args):
        return

    def do_GET(self):
        phone = base64.b64encode(f"ragon-phone:{Forge.TOKEN}".encode()).decode()
        given = self.headers.get("Authorization")
        if given not in (f"token {Forge.TOKEN}", f"Basic {phone}"):
            self.send_response(401)
            self.send_header("WWW-Authenticate", 'Basic realm="forge"')
            self.send_header("Content-Length", "0")
            self.end_headers()
        elif self.path.startswith("/api/v1/"):
            site = {"full_name": Forge.REPO, "default_branch": "main"}
            site |= {"permissions": {"push": True}}
            body = json.dumps({"data": [site] if self.path.endswith("&page=1") else []}).encode()
            self.send_response(200)
            self.send_header("Content-Length", str(len(body)))
            self.end_headers()
            self.wfile.write(body)
        else:
            super().do_GET()


def start_matrix(node):
    """A paired Matrix chat; its bridge is `ragon chat serve`."""
    matrix = MatrixRooms(node.server)
    matrix.set_up(node)
    node.start_bridge()
    matrix.say(node.code("matrix"))
    matrix.wait_for(f"Paired to {messenger_node.USER}")
    return matrix


def start_discord(node, discord):
    """A paired Discord chat, like `start_matrix`."""
    setup = {"token": discord.TOKEN, "consented": 1, "application_id": APPLICATION, "users": {}}
    (node.chat / "discord.json").write_text(json.dumps(setup))
    node.start("chat", "serve", RAGON_API_KEY=node.service_key, **discord.bridge_env())
    discord.command("pair", code=node.code("discord"))
    discord.wait_until_said(f"Paired to {messenger_node.USER}")


def allow_desk_work(node, tmp_path):
    """Turns `/desk` on before the first bridge starts, which is when `ragon` writes its settings."""
    settings = node.codex_home / "config.toml"
    if not settings.exists():
        settings.write_text("[features]\n")
    node.allow_desk_work(tmp_path / "desk")


def runs(node):
    """How often the command ran."""
    return len(node.marker.read_text().splitlines()) if node.marker.exists() else 0


def requests_with(node, question):
    """What the model was asked in the turns of `question`."""
    asked = question_id(question)
    return [each for each in node.server.requests if asked in json.dumps(each["input"][-3:])]


class Telegram(TelegramApi):
    """The Bot API with a card's buttons, the stop button, topics and one group."""

    GROUP = -1001
    BOT = 55

    def __init__(self):
        super().__init__()
        self.RequestHandlerClass = TelegramPeopleHandler
        self.topics = count(41)
        self.delivered = []
        self.gone = set()  # topics somebody deleted
        self.refuses = lambda _method, _body: False  # a call Telegram turns down

    def update(self, **fields):
        with self.changed:
            self.number += 1
            self.updates.append({"update_id": self.number, **fields})
            self.changed.notify_all()

    @staticmethod
    def place(chat, topic):
        """The fields of a message in `topic` of `chat`."""
        kind = "private" if chat > 0 else "supergroup"
        fields = {"chat": {"id": chat, "type": kind}}
        if topic is not None:
            fields |= {"is_topic_message": True, "message_thread_id": topic}
        return fields

    def tag(self, text, *, user, topic):
        """`user` writes `@box_test_bot text` in the group."""
        name = "@box_test_bot"
        mention = {"type": "mention", "offset": 0, "length": len(name)}
        self.say(f"{name} {text}", user=user, entities=[mention], **self.place(self.GROUP, topic))

    def press(self, card, button, *, user=TelegramApi.PHONE):
        """Presses the button named `button` under the bot's message `card`."""
        rows = card["reply_markup"]["inline_keyboard"]
        [data] = [key["callback_data"] for row in rows for key in row if key["text"] == button]
        message = {"message_id": 900, **self.place(card["chat_id"], card.get("message_thread_id"))}
        person = {"id": user, "is_bot": False, "first_name": "Phone"}
        self.update(
            callback_query={"id": "press", "from": person, "data": data, "message": message}
        )

    def press_stop(self, draft):
        """Presses the stop button of the live `draft`."""
        topic = draft.get("message_thread_id")
        fields = {
            "chat": {"id": draft["chat_id"], "type": "private"},
            "draft_id": draft["draft_id"],
        }
        self.update(
            stopped_message_generation=fields | ({"message_thread_id": topic} if topic else {})
        )

    def calls(self, method, text=""):
        """The parameters of the `method` calls that hold `text`."""
        sent = list(self.sent)
        return [body for name, body in sent if name == method and text in json.dumps(body)]

    def wait_for_call(self, method, text="", seconds=30):
        until(lambda: self.calls(method, text), seconds, f"no {method} with {text!r} came")
        return self.calls(method, text)[-1]

    def drafts(self, text):
        return self.calls("sendRichMessageDraft", text) + self.calls("sendMessageDraft", text)

    def wait_for_draft(self, text):
        until(lambda: self.drafts(text), 30, f"no draft with {text!r} came")
        return self.drafts(text)[-1]

    def finished(self, text):
        """The finished messages that hold `text`."""
        return [body for body in self.delivered if text in json.dumps(body)]


class TelegramPeopleHandler(TelegramHandler):
    """The calls about topics, and Telegram's refusals."""

    def reply(self, status, body):
        method, sent = self.path.rsplit("/", 1)[-1], self.call_body
        if method == "getMe" and status == 200:
            body["result"] |= {"has_topics_enabled": True}
        elif method == "createForumTopic":
            body["result"] = {"message_thread_id": next(self.server.topics), "name": sent["name"]}
        elif sent and sent.get("message_thread_id") in self.server.gone:
            status, body = refusal("message thread not found")
        elif sent and self.server.refuses(method, sent):
            status, body = refusal("the message was not taken")
        if status == 200 and method in ("sendMessage", "sendRichMessage"):
            self.server.delivered.append(sent)
        super().reply(status, body)


def refusal(why):
    return 400, {"ok": False, "error_code": 400, "description": f"Bad Request: {why}"}


class Discord(DiscordApi):
    """Discord with a card's buttons and one server channel."""

    GUILD = "400000000000000001"
    CHANNEL = "500000000000000001"

    def __init__(self, folder):
        super().__init__(folder)
        self.RequestHandlerClass = DiscordPeopleHandler
        self.shown = []  # (channel, body) of every message of the bot
        self.answers = []  # the bodies of the interaction answers

    def join_server(self):
        self.send_event("GUILD_CREATE", {"id": self.GUILD, "channels": [{"id": self.CHANNEL}]})

    def tag(self, text, *, user):
        """`user` writes `@bot text` in the server's channel."""
        message = {"id": str(time.time_ns()), "type": 0, "channel_id": self.CHANNEL}
        message |= {"guild_id": self.GUILD, "author": {"id": user, "username": "member"}}
        message |= {"content": f"<@{APPLICATION}> {text}", "mentions": [{"id": APPLICATION}]}
        self.send_event("MESSAGE_CREATE", {**message, "attachments": []})

    def said(self, text, channel=None):
        channel = channel or self.channel(self.PHONE)
        return [
            body
            for place, body in list(self.shown)
            if place == channel and text in json.dumps(body)
        ]

    def wait_until_said(self, text, channel=None):
        until(lambda: self.said(text, channel), 30, f"no {text!r} came, but: {self.shown!r}")
        return self.said(text, channel)[-1]

    def press(self, card, button, *, user=DiscordApi.PHONE):
        rows = card["components"]
        [key] = [
            key["custom_id"]
            for row in rows
            for key in row["components"]
            if key.get("label") == button
        ]
        press = {"id": str(time.time_ns()), "token": f"interaction.{user}", "type": 3, "context": 1}
        press |= {"user": {"id": user, "username": "phone"}, "channel_id": self.channel(user)}
        self.send_event(
            "INTERACTION_CREATE",
            {**press, "data": {"custom_id": key}, "message": {"components": rows}},
        )


class DiscordPeopleHandler(DiscordHandler):
    def do_PATCH(self):  # noqa: N802
        """The bot changes a message, as it does with an answered card."""
        channel, _, number = self.path.split("/")[-3:]
        body = json.loads(self.rfile.read(int(self.headers["Content-Length"])))
        self.server.shown.append((channel, body))
        self.reply(200, {"id": number, "channel_id": channel})

    def message(self, channel, body, status):
        self.server.shown.append((channel, body))
        return super().message(channel, body, status)

    def refuse(self, status, why):
        """A pressed button is answered by changing its message, and servers have commands."""
        if self.path.endswith("/callback") or "/guilds/" in self.path:
            self.server.answers.append(self.path)
            return self.reply(204)
        return super().refuse(status, why)


class MatrixRooms:
    """The rooms of the node's Matrix stand-in: the paired person's own, and a group."""

    TEAM = "!team:example.test"
    MEMBER = round_trip.PHONE
    STRANGER = "@visitor:example.test"

    def __init__(self, server):
        self.server, self.numbers = server, count(1)

    def set_up(self, node):
        state = {"rooms": {self.MEMBER: round_trip.ROOM}, "next_batch": "initial"}
        (node.chat / "matrix-state.json").write_text(json.dumps(state))
        homeserver = f"http://127.0.0.1:{self.server.server_port}"
        setup = {"homeserver": homeserver, "server_name": "example.test", "user_id": round_trip.BOT}
        setup |= {"access_token": "fixture", "allowed": [self.MEMBER]}
        (node.chat / "matrix.json").write_text(json.dumps(setup))

    def event(self, kind, content, *, room, sender):
        number = next(self.numbers)
        event = {"type": kind, "event_id": f"$phone-{number}", "sender": sender, "content": content}
        members = 2 if room == round_trip.ROOM else 3
        joined = {"summary": {"m.joined_member_count": members}, "timeline": {"events": [event]}}
        self.server.events.append({"next_batch": str(number), "rooms": {"join": {room: joined}}})

    def say(self, text, *, reply_to=None):
        content = {"msgtype": "m.text", "body": text}
        if reply_to is not None:
            content["m.relates_to"] = {"m.in_reply_to": {"event_id": reply_to}}
        self.event("m.room.message", content, room=round_trip.ROOM, sender=self.MEMBER)

    def tag(self, text, *, user):
        content = {"msgtype": "m.text", "body": f"{round_trip.BOT}: {text}"}
        content["m.mentions"] = {"user_ids": [round_trip.BOT]}
        self.event("m.room.message", content, room=self.TEAM, sender=user)

    def react(self, card, key, *, room=round_trip.ROOM, user=MEMBER):
        relation = {"rel_type": "m.annotation", "event_id": card, "key": key}
        content = {"m.relates_to": relation}
        self.event("m.reaction", content, room=room, sender=user)

    def shown(self, text, room=round_trip.ROOM):
        """The (event id, content) of the bot's messages in `room` that hold `text`."""
        shown = list(self.server.shown)
        return [
            (event, body) for place, event, body in shown if place == room and text in body["body"]
        ]

    def wait_for(self, text, room=round_trip.ROOM):
        until(lambda: self.shown(text, room), 30, f"no {text!r} came, but: {self.server.shown!r}")
        return self.shown(text, room)[-1]


class Signal(SignalPhone):
    """The owner's phone whose own account the bridge is linked to: the chat is Note to Self."""

    TEAM = "team-group"

    def start(self, node, delivery="messages"):
        """Links the bridge to the owner's account and starts it as its unit does."""
        set_up_signal(node, self)
        file = self.folder / "bridge.json"
        linked = {
            "mode": {"kind": "linked", "ownDevice": 4},
            "ownUuid": OWNER,
            "delivery": delivery,
        }
        linked["owner"] = {"aci": OWNER, "fingerprint": ""}
        file.write_text(json.dumps(json.loads(file.read_text()) | linked))
        service = round_trip.foreground(signal_binary(), signal_service(self), node.home, node.env)
        node.stack.enter_context(service)
        status = self.folder / "run" / "status.json"
        until(
            lambda: status.exists() and json.loads(status.read_text())["webConnected"],
            30,
            "the Signal bridge did not reach the web server",
        )

    def allow_group(self):
        """What `ragon signal group allow` writes after its notice was confirmed."""
        allowed = {self.TEAM: {"name": "Team", "members": []}}
        (self.folder / "groups.json").write_text(json.dumps({"allowed": allowed}))

    def envelope(self, sender, **message):
        assert self.connected.wait(30), "the bridge started no signal-cli"
        self.stamp = max(self.stamp + 1, int(time.time() * 1000))
        envelope = {"sourceUuid": sender, "sourceDevice": 1, "timestamp": self.stamp, **message}
        self.tell({"method": "receive", "params": {"envelope": envelope}})
        return self.stamp

    def say(self, text):
        """The owner writes to themself."""
        sent = {"message": text, "destinationUuid": OWNER, "destinationNumber": "+15550000"}
        return self.envelope(OWNER, syncMessage={"sentMessage": sent})

    def write(self, sender, text):
        """Somebody else writes to the owner."""
        return self.envelope(sender, dataMessage={"message": text})

    def tag(self, sender, text):
        """`sender` tags the owner's account in the group."""
        mention = {"name": "me", "uuid": OWNER, "start": 0, "length": 1}
        group = {"groupId": self.TEAM, "type": "DELIVER"}
        data = {"message": f"\ufffc {text}", "mentions": [mention], "groupInfo": group}
        return self.envelope(sender, dataMessage=data)
