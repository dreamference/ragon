"""A real Matrix homeserver for the messenger release tests, and a phone signed in to it."""

import json
import os
import secrets
import shutil
import subprocess
import time
import urllib.error
import urllib.parse
import urllib.request
from contextlib import contextmanager
from unittest.mock import patch

import pytest
from messenger_node import REFUSALS, until
from test_matrix_homeserver_live import _loopback_argv

from dreamference.chat import matrix_homeserver
from dreamference.chat.matrix_homeserver import MatrixHomeserver

PHONE = "phone"
SERVER_NAME = "matrix.example.test"


def missing(what):
    """A skip for a machine that lacks `what`, a failure under the release gate."""
    if os.environ.get("RAGON_RELEASE_GATE") == "1":
        pytest.fail(f"RAGON_RELEASE_GATE=1 but this machine lacks {what}")
    pytest.skip(f"needs {what}")


@contextmanager
def throwaway(container, chat):
    """The pinned homeserver in the test's own `matrix_container`, with the product's settings.

    Writes the bridge's `matrix.json` in `chat` and gives the phone's account, signed in.
    """
    docker = shutil.which("docker")
    if os.environ.get("RAGON_MATRIX_LIVE") != "1" or docker is None:
        missing("Docker and RAGON_MATRIX_LIVE=1")
    name, port = container
    url, token = f"http://127.0.0.1:{port}", secrets.token_hex(32)
    environment = {**os.environ, matrix_homeserver.TOKEN_ENV: token}
    try:
        started = subprocess.run(
            _loopback_argv(name, port), env=environment, capture_output=True, text=True, timeout=600
        )
        assert started.returncode == 0, started.stderr[-400:]
        with patch.object(matrix_homeserver, "PROXY_URL", url):
            assert MatrixHomeserver.wait_until_answering(), "the homeserver never answered"
            bot = MatrixHomeserver.register("ragon", MatrixHomeserver.password(), token)
            password = MatrixHomeserver.password()
            person = MatrixHomeserver.register(PHONE, password, token)
        assert bot and person, "the homeserver registered no account"
        setup = {"homeserver": url, "server_name": "matrix.test", "allowed": [person["user_id"]]}
        setup |= {"user_id": bot["user_id"], "access_token": bot["access_token"]}
        (chat / "matrix.json").write_text(json.dumps(setup))
        yield MatrixPhone(url, password)
    finally:
        subprocess.run(["docker", "rm", "-f", name], capture_output=True, timeout=60)


class MatrixPhone:
    """A person's Matrix app: signs in, takes the bridge's invitation, writes, reads and reacts."""

    def __init__(self, url, password, opener=None):
        self.url = url
        self.opener = opener or urllib.request.build_opener(urllib.request.ProxyHandler({}))
        self.token = self.room = self.since = None
        self.number = 0
        who = {"type": "m.id.user", "user": PHONE}
        signed_in = self.call(
            "POST", "login", {"type": "m.login.password", "identifier": who, "password": password}
        )
        self.token, self.me = signed_in["access_token"], signed_in["user_id"]
        self.unread = []

    def call(self, method, path, body=None, **query):
        request = urllib.request.Request(
            f"{self.url}/_matrix/client/v3/{path}?{urllib.parse.urlencode(query)}",
            data=None if body is None else json.dumps(body).encode(),
            method=method,
            headers={"Content-Type": "application/json"},
        )
        if self.token:
            request.add_header("Authorization", f"Bearer {self.token}")
        try:
            with self.opener.open(request, timeout=30) as answer:
                return json.loads(answer.read() or b"{}")
        except urllib.error.HTTPError as refused:
            pytest.fail(f"{method} {path.split('/')[0]}: {refused.code} {refused.read()[:300]!r}")

    def sync(self):
        """Reads what is new, and keeps the messages of others in the room."""
        since = {"since": self.since} if self.since else {}
        news = self.call("GET", "sync", timeout=1000, **since)
        self.since = news["next_batch"]
        rooms = news.get("rooms", {})
        events = rooms.get("join", {}).get(self.room, {}).get("timeline", {}).get("events", [])
        theirs = [each for each in events if each["sender"] != self.me]
        self.unread += [each for each in theirs if each["type"] == "m.room.message"]
        return rooms

    def accept_invitation(self):
        """Joins the direct room the bridge opened with this account."""
        invited = {}
        until(lambda: invited.update(self.sync().get("invite", {})) or invited, 30, "no invitation")
        [self.room] = invited
        self.call("POST", f"join/{urllib.parse.quote(self.room)}", {})

    def send(self, kind, content):
        self.number += 1
        room = urllib.parse.quote(self.room)
        self.call("PUT", f"rooms/{room}/send/{kind}/{self.number}", content)

    def say(self, text):
        self.send("m.room.message", {"msgtype": "m.text", "body": text})

    def react(self, event, key):
        """Answers the message `event` with the emoji `key`."""
        place = {"rel_type": "m.annotation", "event_id": event["event_id"], "key": key}
        self.send("m.reaction", {"m.relates_to": place})

    def wait_for(self, text, *, seconds=30):
        """The next message that holds `text`; a sentence about a failure ends the wait."""
        deadline = time.monotonic() + seconds
        seen = []
        while time.monotonic() < deadline:
            if not self.unread:
                self.sync()
                continue
            event = self.unread.pop(0)
            said = event["content"].get("body", "")
            seen.append(said)
            if text in said:
                return event
            if any(refusal in said.lower() for refusal in REFUSALS):
                break
        pytest.fail(f"waited for {text!r}, the phone got: {seen!r}")
