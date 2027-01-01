"""Stand-ins for the messengers whose addresses the product has fixed, for the messenger release tests.

`Internet` takes the calls the built `ragon` makes to those addresses: its HTTP client asks the proxy
that `Internet.env` names, which ends the TLS and leads to a stand-in on loopback. WeCom's client asks
no proxy: `walled_ragon` writes a `ragon` that runs in a network of its own, where WeCom's name leads
to the stand-in too. The product has no setting for any of this.

Every stand-in has `say` and `wait_for` as `messenger_node.TelegramApi` has.
"""

import asyncio
import base64
import hashlib
import json
import ssl
import struct
import sys
import tempfile
import urllib.request
from contextlib import suppress
from http.server import BaseHTTPRequestHandler, ThreadingHTTPServer
from pathlib import Path
from queue import Queue
from threading import Condition, Event, Lock, Thread

import messenger_wall
from messenger_node import TelegramApi, TelegramHandler

from dreamference.vllm_server.model_gate_tls import ModelGateTls

TELEGRAM = "api.telegram.org"
DISCORD = "discord.com"
WECHAT = "ilinkai.weixin.qq.com"
KAKAO = "bot-api.kakao.com"
WECOM = "openws.work.weixin.qq.com"


class Internet:
    """An HTTPS proxy that leads each name of `hosts` to a loopback port, and refuses every other."""

    def __init__(self, folder, hosts):
        self.hosts = hosts
        tls = ModelGateTls.ensure(folder, list(hosts))
        self.authority = tls / "ca.pem"
        self.tls = ssl.SSLContext(ssl.PROTOCOL_TLS_SERVER)
        self.tls.load_cert_chain(tls / "server.pem", tls / "server.key")
        self.refused = []
        self.env = {}

    def __enter__(self):
        # A Unix socket's path has room for about 100 bytes, which pytest's folder may fill alone.
        self.sockets = tempfile.TemporaryDirectory(prefix="ragon-", dir="/tmp")
        self.loop = asyncio.new_event_loop()
        server = self.loop.run_until_complete(asyncio.start_server(self.connect, "127.0.0.1", 0))
        self.env = {
            "HTTPS_PROXY": f"http://127.0.0.1:{server.sockets[0].getsockname()[1]}",
            "NO_PROXY": "localhost,127.0.0.1",
            "SSL_CERT_FILE": str(self.authority),
        }
        self.thread = Thread(target=self.loop.run_forever, daemon=True)
        self.thread.start()
        return self

    def __exit__(self, *_):
        asyncio.run_coroutine_threadsafe(self.hang_up(), self.loop).result(10)
        self.loop.call_soon_threadsafe(self.loop.stop)
        self.thread.join()
        self.sockets.cleanup()

    async def hang_up(self):
        """Ends every open connection."""
        tasks = asyncio.all_tasks() - {asyncio.current_task()}
        for task in tasks:
            task.cancel()
        await asyncio.gather(*tasks, return_exceptions=True)

    async def connect(self, reader, writer):
        """One `CONNECT host:443`."""
        with suppress(OSError, ssl.SSLError, asyncio.IncompleteReadError):
            head = await reader.readuntil(b"\r\n\r\n")
            host = head.split()[1].decode().partition(":")[0]
            if head.split()[0] != b"CONNECT" or host not in self.hosts:
                self.refused.append(host)
                writer.write(b"HTTP/1.1 403 Forbidden\r\nContent-Length: 0\r\n\r\n")
                writer.close()
                return
            writer.write(b"HTTP/1.1 200 Connection established\r\n\r\n")
            await writer.start_tls(self.tls)
            await messenger_wall.join(
                reader, writer, asyncio.open_connection("127.0.0.1", self.hosts[host])
            )

    def socket(self, port, *, tls=False):
        """The path of a new Unix socket that leads to `port`; with `tls` its clients speak TLS."""
        path = Path(self.sockets.name) / str(port)
        context = self.tls if tls else None

        async def client(reader, writer):
            await messenger_wall.join(reader, writer, asyncio.open_connection("127.0.0.1", port))

        started = asyncio.start_unix_server(client, path, ssl=context)
        asyncio.run_coroutine_threadsafe(started, self.loop).result(10)
        return path


def walled_ragon(folder, ragon, internet, host, ports):
    """A `ragon` in a network of its own, which has `ports` of this machine and `host` alone.

    Needs `bwrap`, as the product's own sandbox does.
    """
    folder.mkdir()
    doors = {port: internet.socket(port) for port in ports}
    doors[443] = internet.socket(internet.hosts[host], tls=True)
    names = folder / "hosts"
    names.write_text(f"127.0.0.1 localhost {host}\n")
    inside = [
        sys.executable,
        "-I",
        messenger_wall.__file__,
        *(f"{port}={path}" for port, path in doors.items()),
    ]
    wall = ["bwrap", "--die-with-parent", "--dev-bind", "/", "/", "--ro-bind", names, "/etc/hosts"]
    wall += ["--unshare-user", "--unshare-net", "--uid", "0", "--gid", "0"]
    wall += ["--cap-add", "CAP_NET_BIND_SERVICE", "--", *inside, "--", ragon]
    program = folder / "ragon"
    quoted = " ".join("'" + str(word).replace("'", "'\\''") + "'" for word in wall)
    program.write_text(f'#!/bin/sh\nexec {quoted} "$@"\n')
    program.chmod(0o700)
    return str(program)


class SignInTelegram(TelegramApi):
    """A Bot API that takes one token, `token`, and can be out of order (`down`)."""

    def __init__(self):
        super().__init__()
        self.RequestHandlerClass = SignInTelegramHandler
        self.token = TelegramApi.TOKEN
        self.down = Event()
        self.tokens = []  # the token of every call

    def calls_with(self, token):
        """How many calls came with `token`."""
        return self.tokens.count(token)


class SignInTelegramHandler(TelegramHandler):
    """One call, with the token as it is now."""

    def do_POST(self):  # noqa: N802
        token, _, method = self.path.removeprefix("/bot").rpartition("/")
        self.server.tokens.append(token)
        known = token == self.server.token and not self.server.down.is_set()
        if known:
            self.path = f"/bot{TelegramApi.TOKEN}/{method}"
            return super().do_POST()
        self.rfile.read(int(self.headers.get("Content-Length", 0)))
        if self.server.down.is_set():
            return self.reply(503, {"ok": False, "error_code": 503, "description": "Unavailable"})
        return self.reply(401, {"ok": False, "error_code": 401, "description": "Unauthorized"})

    do_GET = do_POST  # noqa: N815


class Phone(ThreadingHTTPServer):
    """What the stand-ins below share: a loopback server and the messages that reached the phone."""

    daemon_threads = True

    def __init__(self, handler):
        super().__init__(("127.0.0.1", 0), handler)
        self.messages = Queue()
        self.changed = Condition()
        self.down = Event()
        self.number = 0
        self.live = None

    def wait_for(self, text, *, user=None, seconds=30):
        """As `TelegramApi.wait_for`, for the person this messenger's phone belongs to."""
        return TelegramApi.wait_for(self, text, user=user or self.PHONE, seconds=seconds)

    def __enter__(self):
        Thread(target=self.serve_forever, daemon=True).start()
        return self

    def __exit__(self, *_):
        self.shutdown()
        self.server_close()

    def got(self, user, text):
        """`text` is finished on the phone of `user`."""
        self.messages.put({"chat_id": user, "text": text})

    def next_number(self):
        with self.changed:
            self.number += 1
            return self.number

    def push(self, frame):
        """Sends `frame` on the bridge's open WebSocket."""
        with self.changed:
            assert self.changed.wait_for(lambda: self.live, 30), "the bridge opened no connection"
            self.live.send(frame)

    def opened(self, socket):
        with self.changed:
            self.live = socket
            self.changed.notify_all()

    def hang_up(self):
        """Closes the bridge's WebSocket from the messenger's side."""
        with self.changed:
            if self.live:
                self.live.close()
            self.live = None


class PhoneHandler(BaseHTTPRequestHandler):
    """JSON calls and the messenger's side of a WebSocket."""

    protocol_version = "HTTP/1.1"

    def log_message(self, message_format, *args):
        return

    def body(self):
        return json.loads(self.rfile.read(int(self.headers.get("Content-Length", 0))) or b"{}")

    reply = TelegramHandler.reply

    def upgrade(self):
        """Answers the WebSocket handshake; the returned socket has `send` and `receive`."""
        magic = b"258EAFA5-E914-47DA-95CA-C5AB0DC85B11"
        key = hashlib.sha1(self.headers["Sec-WebSocket-Key"].encode() + magic).digest()
        self.send_response(101)
        self.send_header("Upgrade", "websocket")
        self.send_header("Connection", "Upgrade")
        self.send_header("Sec-WebSocket-Accept", base64.b64encode(key).decode())
        self.end_headers()
        self.close_connection = True
        return WebSocket(self)


class WebSocket:
    """Whole JSON messages over an upgraded connection."""

    def __init__(self, handler):
        self.handler = handler
        self.lock = Lock()

    def send(self, value, opcode=1):
        data = value if isinstance(value, bytes) else json.dumps(value).encode()
        size = bytes([len(data)]) if len(data) < 126 else b"\x7e" + struct.pack(">H", len(data))
        with self.lock, suppress(OSError):
            self.handler.wfile.write(bytes([0x80 | opcode]) + size + data)
            self.handler.wfile.flush()

    def close(self):
        self.send(struct.pack(">H", 1001), opcode=8)

    def receive(self):
        """The next message, or None once the connection has ended."""
        text = b""
        while frame := self.frame():
            first, data = frame
            opcode = first & 0x0F
            if opcode == 8:
                return None
            if opcode == 9:
                self.send(data, opcode=10)
            elif opcode < 2:
                text += data
                if first & 0x80:
                    return json.loads(text)
        return None

    def frame(self):
        """The first byte and the content of the client's next frame, or None at the end."""
        read = self.handler.rfile.read
        try:
            head = read(2)
            if len(head) < 2:
                return None
            size = head[1] & 0x7F
            if size > 125:
                size = int.from_bytes(read(2 if size == 126 else 8), "big")
            key = read(4)  # a client masks every frame
            return head[0], bytes(byte ^ key[at % 4] for at, byte in enumerate(read(size)))
        except OSError:
            return None


class WeComApi(Phone):
    """WeCom's bot connection."""

    BOT = "bot_fixture"
    PHONE = "member_one"

    def __init__(self):
        super().__init__(WeComHandler)
        self.secret = "wecom-fixture-secret"
        self.drafts = Queue()

    def say(self, text, *, user=PHONE):
        number = self.next_number()
        body = {"msgid": f"m{number}", "aibotid": self.BOT, "chattype": "single"}
        body |= {"from": {"userid": user}, "msgtype": "text", "text": {"content": text}}
        headers = {"req_id": f"{user}:{number}"}
        self.push({"cmd": "aibot_msg_callback", "headers": headers, "body": body})


class WeComHandler(PhoneHandler):
    """One connection of the bridge."""

    def do_GET(self):
        socket = self.upgrade()
        while frame := socket.receive():
            request = frame["headers"]["req_id"]
            body = frame.get("body") or {}
            if frame["cmd"] == "aibot_subscribe":
                good = (body["bot_id"], body["secret"]) == (WeComApi.BOT, self.server.secret)
                socket.send({"headers": {"req_id": request}, "errcode": 0 if good else 40001})
                if good:
                    self.server.opened(socket)
            elif frame["cmd"] == "ping":
                socket.send({"headers": {"req_id": request}, "errcode": 0})
            elif frame["cmd"] == "aibot_respond_msg":
                stream = body["stream"]
                if stream["finish"]:
                    self.server.messages.put(
                        {
                            "chat_id": request.partition(":")[0],
                            "text": stream["content"],
                            "request": request,
                            "stream_id": stream["id"],
                        }
                    )
                else:
                    self.server.drafts.put((request, stream["id"]))


class WeChatApi(Phone):
    """Tencent's iLink, which the bridge polls."""

    TOKEN = "ilink-fixture-token"
    BOT = "bot@im.bot"
    PHONE = "wxid-phone@im.wechat"

    def __init__(self):
        super().__init__(WeChatHandler)
        self.waiting = []
        self.contexts = set()

    def say(self, text, *, user=PHONE):
        number = self.next_number()
        item = {"type": 1, "text_item": {"text": text}}
        message = {"message_id": number, "message_type": 1, "from_user_id": user}
        message |= {"to_user_id": self.BOT, "context_token": f"c{number}", "item_list": [item]}
        with self.changed:
            self.contexts.add((user, message["context_token"]))
            self.waiting.append(message)
            self.changed.notify_all()


class WeChatHandler(PhoneHandler):
    """One iLink call."""

    def do_POST(self):
        body, server = self.body(), self.server
        if self.headers.get("Authorization") != f"Bearer {WeChatApi.TOKEN}":
            return self.reply(401, {})
        if self.path == "/ilink/bot/getupdates":
            with server.changed:
                server.changed.wait_for(lambda: server.waiting, 0.25)
                said, server.waiting = server.waiting, []
            answer = {"ret": 0, "msgs": said, "get_updates_buf": str(server.number)}
            return self.reply(200, answer)
        if self.path == "/ilink/bot/sendmessage":
            # A message reaches the phone only in a conversation which that phone opened.
            if (body["msg"]["to_user_id"], body["msg"]["context_token"]) not in server.contexts:
                return self.reply(200, {"ret": -2, "errmsg": "no such conversation"})
            for item in body["msg"]["item_list"]:
                server.got(body["msg"]["to_user_id"], item["text_item"]["text"])
        return self.reply(200, {"ret": 0})


class KakaoApi(Phone):
    """Kakao's chatbot server: it posts each message to the skill's address and takes callbacks."""

    BOT = "kakao-bot-1"
    PHONE = "phone-botuserkey"

    def __init__(self):
        super().__init__(KakaoHandler)
        self.skill = ""  # the address `ragon chat kakao setup` prints
        self.tls = ssl.create_default_context()
        self.tls.check_hostname = False
        self.tls.verify_mode = ssl.CERT_NONE

    def say(self, text, *, user=PHONE):
        number = self.next_number()
        callback = f"https://{KAKAO}/callback/{user}/{number}"
        asked = {"user": {"id": user, "type": "botUserKey"}, "utterance": text}
        asked |= {"callbackUrl": callback, "block": {"id": "b1"}, "requestId": f"r{number}"}
        body = json.dumps({"bot": {"id": self.BOT}, "userRequest": asked}).encode()
        headers = {"Content-Type": "application/json"}
        request = urllib.request.Request(self.skill, data=body, headers=headers)
        opener = urllib.request.build_opener(
            urllib.request.ProxyHandler({}), urllib.request.HTTPSHandler(context=self.tls)
        )
        with opener.open(request, timeout=10) as answer:
            self.said(user, json.loads(answer.read()))

    def said(self, user, reply, *, callback=False):
        """The texts of a skill reply; `useCallback` alone has none."""
        for output in reply.get("template", {}).get("outputs", []):
            self.messages.put(
                {
                    "chat_id": user,
                    "text": output.get("simpleText", {}).get("text", ""),
                    "callback": callback,
                }
            )


class KakaoHandler(PhoneHandler):
    """One callback, which Kakao takes once."""

    def do_POST(self):
        self.server.said(self.path.split("/")[2], self.body(), callback=True)
        return self.reply(200, {"status": "SUCCESS"})


class DiscordApi(Phone):
    """Discord's REST calls and its Gateway, for one bot."""

    APPLICATION = "111222333444555666"
    PHONE = "42"
    CHANNEL = "4200"

    def __init__(self):
        super().__init__(DiscordHandler)
        self.token = "good-discord-token-0123456789"
        self.commands = None

    def say(self, text):
        author = {"id": self.PHONE, "username": "phone"}
        message = {"id": str(1000 + self.next_number()), "type": 0, "channel_id": self.CHANNEL}
        message |= {"author": author, "content": text, "attachments": []}
        self.push({"op": 0, "s": self.number, "t": "MESSAGE_CREATE", "d": message})


class DiscordHandler(PhoneHandler):
    """One REST call, or one Gateway connection."""

    def call(self):
        server, body = self.server, self.body()
        path = self.path.removeprefix("/api/v10")
        if server.down.is_set():
            return self.reply(503, {"message": "503: Service Unavailable"})
        if self.headers.get("Upgrade"):
            return self.gateway()
        if self.headers.get("Authorization") != f"Bot {server.token}":
            return self.reply(401, {"message": "401: Unauthorized", "code": 0})
        answer = {}
        if path == "/users/@me":
            answer = {"id": "9", "username": "ragon-fixture"}
        elif path == "/applications/@me":
            answer = {"id": server.APPLICATION, "bot_public": False}
        elif path == "/gateway/bot":
            answer = {"url": f"ws://127.0.0.1:{server.server_port}"}
        elif path.endswith("/commands"):
            answer = server.commands = body
        elif path == f"/channels/{server.CHANNEL}/messages":
            server.got(server.PHONE, body.get("content") or json.dumps(body))
            answer = {"id": str(5000 + server.next_number()), "channel_id": server.CHANNEL}
        return self.reply(200, answer)

    do_GET = do_POST = do_PUT = do_PATCH = do_DELETE = call  # noqa: N815

    def gateway(self):
        server, socket = self.server, self.upgrade()
        socket.send({"op": 10, "d": {"heartbeat_interval": 40000}})
        while frame := socket.receive():
            if frame["op"] == 1:
                socket.send({"op": 11})
            elif frame["op"] in (2, 6):
                if frame["d"]["token"] != server.token:
                    return socket.send(struct.pack(">H", 4004), opcode=8)
                ready = {"session_id": "s1"}
                ready["resume_gateway_url"] = f"ws://127.0.0.1:{server.server_port}"
                kind = "READY" if frame["op"] == 2 else "RESUMED"
                socket.send({"op": 0, "s": server.next_number(), "t": kind, "d": ready})
                server.opened(socket)
        return None
